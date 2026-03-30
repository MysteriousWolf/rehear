use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, SupportedStreamConfig};
use thiserror::Error;
use tracing::{debug, info, warn};

use super::buffer::PlaybackCursor;
use super::decoder::DecodedAudio;
use crate::dsp::stretch::{MAX_BLOCK, PitchTempoProcessor};

#[derive(Debug, Error)]
pub enum OutputError {
    #[error("no default output device available")]
    NoDevice,
    #[error("failed to query output configs: {0}")]
    SupportedConfigs(#[from] cpal::SupportedStreamConfigsError),
    #[error("default config error: {0}")]
    DefaultConfig(#[from] cpal::DefaultStreamConfigError),
    #[error("failed to build output stream: {0}")]
    BuildStream(#[from] cpal::BuildStreamError),
    #[error("failed to start output stream: {0}")]
    PlayStream(#[from] cpal::PlayStreamError),
    #[error("sample format {0:?} is not supported")]
    UnsupportedFormat(SampleFormat),
}

/// Shared parameters that the audio callback reads atomically.
struct SharedParams {
    /// Playing flag -- false means output silence.
    playing: AtomicBool,
    /// Pitch scale as raw f64 bits (2^(semitones/12)).
    pitch_bits: AtomicU64,
    /// Time ratio as raw f64 bits (output_dur / input_dur).
    tempo_bits: AtomicU64,
    /// When true, the callback resets rubberband on its next invocation
    /// (after a seek or stop).
    flush: AtomicBool,
}

impl SharedParams {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            playing: AtomicBool::new(false),
            pitch_bits: AtomicU64::new(f64::to_bits(1.0)),
            tempo_bits: AtomicU64::new(f64::to_bits(1.0)),
            flush: AtomicBool::new(false),
        })
    }
}

/// Per-stem mixing parameters shared between the engine thread and the
/// audio callback. Index order: 0=Vocals, 1=Drums, 2=Bass, 3=Other.
pub struct StemParams {
    /// Per-stem volume as f32 bits (1.0 = full level, 0.0 = silent).
    pub volumes: [AtomicU32; 4],
    pub muted: [AtomicBool; 4],
}

impl StemParams {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            volumes: [
                AtomicU32::new(f32::to_bits(1.0)),
                AtomicU32::new(f32::to_bits(1.0)),
                AtomicU32::new(f32::to_bits(1.0)),
                AtomicU32::new(f32::to_bits(1.0)),
            ],
            muted: [
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
            ],
        })
    }
}

pub struct AudioOutput {
    _stream: cpal::Stream,
    cursor: PlaybackCursor,
    params: Arc<SharedParams>,
    /// Populated only when the output was created via `new_stems`.
    pub stem_params: Option<Arc<StemParams>>,
}

impl AudioOutput {
    pub fn new(audio: &DecodedAudio) -> Result<Self, OutputError> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or(OutputError::NoDevice)?;
        info!(
            device = %device.name().unwrap_or_else(|_| "unknown".into()),
            "output device selected"
        );

        let config = choose_config(&device, audio.sample_rate)?;
        let output_rate = config.sample_rate().0;
        let output_ch = config.channels() as usize;
        let sample_format = config.sample_format();

        if output_rate != audio.sample_rate {
            warn!(
                source_rate = audio.sample_rate,
                output_rate, "sample rate mismatch; rubberband will compensate via time ratio"
            );
        }

        info!(output_rate, output_ch, format = ?sample_format, "stream config negotiated");

        let stream_config: cpal::StreamConfig = config.into();
        let total_frames = audio.samples.len() / audio.channels as usize;

        let cursor = PlaybackCursor::new(total_frames, audio.sample_rate);
        let params = SharedParams::new();

        let samples = Arc::clone(&audio.samples);
        let frame_arc = cursor.frame_arc();
        let params_cb = Arc::clone(&params);
        let decoded_ch = audio.channels as usize;

        let stream = match sample_format {
            SampleFormat::F32 => build_stream::<f32>(
                &device,
                &stream_config,
                samples,
                frame_arc,
                params_cb,
                decoded_ch,
                output_ch,
                total_frames,
                output_rate,
                |f| f,
            )?,
            SampleFormat::I16 => build_stream::<i16>(
                &device,
                &stream_config,
                samples,
                frame_arc,
                params_cb,
                decoded_ch,
                output_ch,
                total_frames,
                output_rate,
                |f| (f.clamp(-1.0, 1.0) * i16::MAX as f32) as i16,
            )?,
            SampleFormat::U16 => build_stream::<u16>(
                &device,
                &stream_config,
                samples,
                frame_arc,
                params_cb,
                decoded_ch,
                output_ch,
                total_frames,
                output_rate,
                |f| ((f + 1.0) * 0.5 * u16::MAX as f32) as u16,
            )?,
            other => return Err(OutputError::UnsupportedFormat(other)),
        };

        stream.play()?;
        info!("audio stream started");

        Ok(Self {
            _stream: stream,
            cursor,
            params,
            stem_params: None,
        })
    }

    /// Create a stem-mixing audio output. Each of the four `stems` goes
    /// through its own rubberband instance; their outputs are mixed according
    /// to per-stem volume and mute flags in the returned `Arc<StemParams>`.
    ///
    /// All stems must have the same sample rate, channel count, and length
    /// (guaranteed when they come from demucs).
    pub fn new_stems(stems: &[&DecodedAudio; 4]) -> Result<Self, OutputError> {
        let first = stems[0];
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or(OutputError::NoDevice)?;
        info!(
            device = %device.name().unwrap_or_else(|_| "unknown".into()),
            "stem output device selected"
        );

        let config = choose_config(&device, first.sample_rate)?;
        let output_rate = config.sample_rate().0;
        let output_ch = config.channels() as usize;
        let sample_format = config.sample_format();
        let decoded_ch = first.channels as usize;
        let total_frames = first.samples.len() / decoded_ch;

        info!(output_rate, output_ch, format = ?sample_format, "stem stream config negotiated");

        let stream_config: cpal::StreamConfig = config.into();
        let cursor = PlaybackCursor::new(total_frames, first.sample_rate);
        let params = SharedParams::new();
        let stem_params = StemParams::new();

        let all_samples: Vec<Arc<Vec<f32>>> =
            stems.iter().map(|s| Arc::clone(&s.samples)).collect();
        let frame_arc = cursor.frame_arc();
        let params_cb = Arc::clone(&params);
        let sp_cb = Arc::clone(&stem_params);

        let stream = match sample_format {
            SampleFormat::F32 => build_stream_stems::<f32>(
                &device,
                &stream_config,
                all_samples,
                frame_arc,
                params_cb,
                sp_cb,
                decoded_ch,
                output_ch,
                total_frames,
                output_rate,
                |f| f,
            )?,
            SampleFormat::I16 => build_stream_stems::<i16>(
                &device,
                &stream_config,
                all_samples,
                frame_arc,
                params_cb,
                sp_cb,
                decoded_ch,
                output_ch,
                total_frames,
                output_rate,
                |f| (f.clamp(-1.0, 1.0) * i16::MAX as f32) as i16,
            )?,
            SampleFormat::U16 => build_stream_stems::<u16>(
                &device,
                &stream_config,
                all_samples,
                frame_arc,
                params_cb,
                sp_cb,
                decoded_ch,
                output_ch,
                total_frames,
                output_rate,
                |f| ((f + 1.0) * 0.5 * u16::MAX as f32) as u16,
            )?,
            other => return Err(OutputError::UnsupportedFormat(other)),
        };

        stream.play()?;
        info!("stem audio stream started");

        Ok(Self {
            _stream: stream,
            cursor,
            params,
            stem_params: Some(stem_params),
        })
    }

    pub fn play(&self) {
        self.params.playing.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.params.playing.store(false, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.params.playing.store(false, Ordering::Release);
        self.params.flush.store(true, Ordering::Relaxed);
        self.cursor.reset();
    }

    pub fn seek(&self, pos: Duration) {
        self.cursor.seek(pos);
        // Signal the callback to reset rubberband and re-prime from new pos.
        self.params.flush.store(true, Ordering::Relaxed);
    }

    /// `scale` = 2^(semitones/12). Applied on the next callback invocation.
    pub fn set_pitch_scale(&self, scale: f64) {
        debug!(scale, "pitch scale updated");
        self.params
            .pitch_bits
            .store(f64::to_bits(scale), Ordering::Relaxed);
    }

    /// `ratio` = output_duration / input_duration. Applied on the next callback.
    pub fn set_time_ratio(&self, ratio: f64) {
        debug!(ratio, "time ratio updated");
        self.params
            .tempo_bits
            .store(f64::to_bits(ratio), Ordering::Relaxed);
    }

    /// Set per-stem volume (0.0 - 1.0). `idx`: 0=Vocals 1=Drums 2=Bass 3=Other.
    pub fn set_stem_volume(&self, idx: usize, vol: f32) {
        if let Some(ref sp) = self.stem_params {
            if idx < 4 {
                sp.volumes[idx].store(vol.to_bits(), Ordering::Relaxed);
            }
        }
    }

    /// Mute or unmute a stem. `idx`: 0=Vocals 1=Drums 2=Bass 3=Other.
    pub fn set_stem_muted(&self, idx: usize, muted: bool) {
        if let Some(ref sp) = self.stem_params {
            if idx < 4 {
                sp.muted[idx].store(muted, Ordering::Relaxed);
            }
        }
    }

    pub fn position(&self) -> Duration {
        self.cursor.position()
    }

    pub fn is_at_end(&self) -> bool {
        self.cursor.is_at_end()
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.params.playing.store(false, Ordering::Relaxed);
        debug!("audio output dropped");
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn choose_config(
    device: &cpal::Device,
    preferred_rate: u32,
) -> Result<SupportedStreamConfig, OutputError> {
    let sr = SampleRate(preferred_rate);
    let matched = device
        .supported_output_configs()?
        .filter(|c| c.min_sample_rate() <= sr && sr <= c.max_sample_rate())
        .min_by_key(|c| {
            if c.sample_format() == SampleFormat::F32 {
                0u8
            } else {
                1
            }
        });

    if let Some(range) = matched {
        return Ok(range.with_sample_rate(sr));
    }

    warn!(
        preferred_rate,
        "no config supports requested sample rate, falling back to device default"
    );
    Ok(device.default_output_config()?)
}

/// Build a cpal output stream that mixes four stems through independent
/// rubberband instances. All stems share a single position cursor, pitch
/// scale, and tempo ratio. Per-stem volume and mute are read from
/// `StemParams` atomics on every callback.
#[allow(clippy::too_many_arguments)]
fn build_stream_stems<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    all_samples: Vec<Arc<Vec<f32>>>,
    position: Arc<AtomicUsize>,
    params: Arc<SharedParams>,
    stem_params: Arc<StemParams>,
    decoded_ch: usize,
    output_ch: usize,
    total_frames: usize,
    output_rate: u32,
    convert: fn(f32) -> T,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample + Send + 'static,
{
    // One rubberband instance per stem. All are primed identically so they
    // stay sample-accurate through the whole track.
    let mut rbs: Vec<PitchTempoProcessor> = (0..4)
        .map(|_| {
            let mut rb = PitchTempoProcessor::new(output_rate, decoded_ch);
            rb.prime();
            rb
        })
        .collect();

    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            if !params.playing.load(Ordering::Relaxed) {
                data.iter_mut().for_each(|s| *s = convert(0.0));
                return;
            }

            // Reset all stretchers after seek/stop.
            if params.flush.swap(false, Ordering::Relaxed) {
                for rb in rbs.iter_mut() {
                    rb.reset();
                    rb.prime();
                }
            }

            let pitch = f64::from_bits(params.pitch_bits.load(Ordering::Relaxed));
            let tempo = f64::from_bits(params.tempo_bits.load(Ordering::Relaxed));
            for rb in rbs.iter_mut() {
                rb.set_pitch_scale(pitch);
                rb.set_time_ratio(tempo);
            }

            // Read mix parameters once per callback to avoid per-frame atomics.
            let vols: [f32; 4] = std::array::from_fn(|i| {
                f32::from_bits(stem_params.volumes[i].load(Ordering::Relaxed))
            });
            let mutes: [bool; 4] =
                std::array::from_fn(|i| stem_params.muted[i].load(Ordering::Relaxed));

            let frames_needed = data.len() / output_ch;
            let mut written = 0usize;

            'fill: loop {
                // All rbs are driven identically so their available counts match.
                let avail = rbs[0].available();
                if avail > 0 {
                    let to_get = avail.min(frames_needed - written).min(MAX_BLOCK);

                    // Retrieve output from every stem into their own out_bufs.
                    for rb in rbs.iter_mut() {
                        rb.retrieve(to_get);
                    }

                    // Mix and write to output buffer.
                    for frame in 0..to_get {
                        for ch in 0..output_ch {
                            let src_ch = ch.min(decoded_ch - 1);
                            let mut mix = 0.0f32;
                            for (i, rb) in rbs.iter().enumerate() {
                                if !mutes[i] {
                                    mix += rb.out_bufs[src_ch][frame] * vols[i];
                                }
                            }
                            data[(written + frame) * output_ch + ch] = convert(mix);
                        }
                    }
                    written += to_get;
                    if written >= frames_needed {
                        break 'fill;
                    }
                }

                // All rbs have the same samples_required since they're in sync.
                let needed = rbs[0].samples_required();
                if needed == 0 {
                    break 'fill;
                }

                let pos = position.load(Ordering::Relaxed);
                let to_feed = needed.min(MAX_BLOCK);

                if pos >= total_frames {
                    // Flush all stems with silence to drain rubberband tails.
                    for rb in rbs.iter_mut() {
                        for buf in rb.in_bufs.iter_mut() {
                            buf[..to_feed].fill(0.0);
                        }
                        rb.process(to_feed, true);
                    }
                    if rbs[0].available() == 0 {
                        params.playing.store(false, Ordering::Relaxed);
                        break 'fill;
                    }
                } else {
                    let actual = to_feed.min(total_frames - pos);
                    let is_final = pos + actual >= total_frames;

                    // Feed each stem from its decoded buffer.
                    for (stem_idx, rb) in rbs.iter_mut().enumerate() {
                        let stem_samples = &all_samples[stem_idx];
                        for frame in 0..actual {
                            let base = (pos + frame) * decoded_ch;
                            for ch in 0..decoded_ch {
                                rb.in_bufs[ch][frame] = stem_samples[base + ch];
                            }
                        }
                        if actual < to_feed {
                            for buf in rb.in_bufs.iter_mut() {
                                buf[actual..to_feed].fill(0.0);
                            }
                        }
                        rb.process(to_feed, is_final);
                    }

                    // Advance position once (all stems consumed the same frames).
                    position.store(pos + actual, Ordering::Relaxed);

                    if is_final {
                        params.playing.store(false, Ordering::Relaxed);
                    }
                }
            }

            // Silence any frames we couldn't produce.
            for frame in written..frames_needed {
                for ch in 0..output_ch {
                    data[frame * output_ch + ch] = convert(0.0);
                }
            }
        },
        |e| tracing::error!(err = %e, "stem audio stream error"),
        None,
    )
}

/// Build a cpal output stream that runs the rubberband stretcher in the hot path.
///
/// The stretcher is owned exclusively by the callback closure (never shared).
/// All tunable parameters come in via `Arc<SharedParams>` atomics.
///
/// `convert` maps the f32 output of rubberband to the cpal sample type T.
fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: Arc<Vec<f32>>,
    position: Arc<AtomicUsize>,
    params: Arc<SharedParams>,
    decoded_ch: usize,
    output_ch: usize,
    total_frames: usize,
    output_rate: u32,
    convert: fn(f32) -> T,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample + Send + 'static,
{
    // The stretcher lives entirely in the closure -- only the audio thread
    // ever touches it.
    let mut rb = PitchTempoProcessor::new(output_rate, decoded_ch);
    rb.prime();

    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            // --- Silence when paused ----------------------------------------
            if !params.playing.load(Ordering::Relaxed) {
                data.iter_mut().for_each(|s| *s = convert(0.0));
                return;
            }

            // --- Reset rubberband after seek/stop ----------------------------
            if params.flush.swap(false, Ordering::Relaxed) {
                rb.reset();
                rb.prime();
            }

            // --- Sync parameters from atomics --------------------------------
            let pitch = f64::from_bits(params.pitch_bits.load(Ordering::Relaxed));
            let tempo = f64::from_bits(params.tempo_bits.load(Ordering::Relaxed));
            rb.set_pitch_scale(pitch);
            rb.set_time_ratio(tempo);

            // --- Fill output -------------------------------------------------
            let frames_needed = data.len() / output_ch;
            let mut written = 0usize;

            'fill: loop {
                // Retrieve whatever rubberband has ready.
                let avail = rb.available();
                if avail > 0 {
                    let to_get = avail.min(frames_needed - written).min(MAX_BLOCK);
                    let got = rb.retrieve(to_get);
                    for frame in 0..got {
                        for ch in 0..output_ch {
                            let src_ch = ch.min(decoded_ch - 1);
                            let sample = rb.out_bufs[src_ch][frame];
                            data[(written + frame) * output_ch + ch] = convert(sample);
                        }
                    }
                    written += got;
                    if written >= frames_needed {
                        break 'fill;
                    }
                }

                // Feed more input to rubberband.
                let needed = rb.samples_required();
                if needed == 0 {
                    // Nothing required and nothing available -- give up.
                    break 'fill;
                }

                let pos = position.load(Ordering::Relaxed);
                let to_feed = needed.min(MAX_BLOCK);

                if pos >= total_frames {
                    // End of source: flush rubberband's tail with silence.
                    for buf in rb.in_bufs.iter_mut() {
                        buf[..to_feed].fill(0.0);
                    }
                    rb.process(to_feed, true);
                    if rb.available() == 0 {
                        params.playing.store(false, Ordering::Relaxed);
                        break 'fill;
                    }
                } else {
                    let actual = to_feed.min(total_frames - pos);
                    let is_final = pos + actual >= total_frames;

                    // Deinterleave from the decoded buffer into per-channel scratch.
                    for frame in 0..actual {
                        let base = (pos + frame) * decoded_ch;
                        for ch in 0..decoded_ch {
                            rb.in_bufs[ch][frame] = samples[base + ch];
                        }
                    }
                    // Zero-pad if we couldn't fill the full block.
                    if actual < to_feed {
                        for buf in rb.in_bufs.iter_mut() {
                            buf[actual..to_feed].fill(0.0);
                        }
                    }

                    rb.process(to_feed, is_final);
                    position.store(pos + actual, Ordering::Relaxed);

                    if is_final {
                        params.playing.store(false, Ordering::Relaxed);
                    }
                }
            }

            // Silence any frames we couldn't produce.
            for frame in written..frames_needed {
                for ch in 0..output_ch {
                    data[frame * output_ch + ch] = convert(0.0);
                }
            }
        },
        |e| tracing::error!(err = %e, "audio stream error"),
        None,
    )
}

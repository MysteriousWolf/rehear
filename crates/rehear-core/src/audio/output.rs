use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, SupportedStreamConfig};
use thiserror::Error;
use tracing::{debug, info, warn};

use super::buffer::PlaybackCursor;
use super::decoder::DecodedAudio;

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

pub struct AudioOutput {
    // Kept alive to prevent the cpal stream from being dropped and stopped.
    _stream: cpal::Stream,
    cursor: PlaybackCursor,
    playing: Arc<AtomicBool>,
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
                output_rate,
                "sample rate mismatch -- playback will run at wrong speed until resampling is added"
            );
        }
        if output_ch != audio.channels as usize {
            debug!(
                decoded_ch = audio.channels,
                output_ch,
                "channel count differs -- will clamp/duplicate channels"
            );
        }

        info!(
            output_rate,
            output_ch,
            format = ?sample_format,
            "stream config negotiated"
        );

        let stream_config: cpal::StreamConfig = config.into();
        let total_frames = audio.samples.len() / audio.channels as usize;

        let cursor = PlaybackCursor::new(total_frames, audio.sample_rate);
        let playing = Arc::new(AtomicBool::new(false));

        // Clones for the callback (cheap Arc clones).
        let samples = Arc::clone(&audio.samples);
        let frame_arc = cursor.frame_arc();
        let playing_cb = Arc::clone(&playing);
        let decoded_ch = audio.channels as usize;

        let stream = match sample_format {
            SampleFormat::F32 => build_stream::<f32>(
                &device,
                &stream_config,
                samples,
                frame_arc,
                playing_cb,
                decoded_ch,
                output_ch,
                total_frames,
                |f| f,
            )?,
            SampleFormat::I16 => build_stream::<i16>(
                &device,
                &stream_config,
                samples,
                frame_arc,
                playing_cb,
                decoded_ch,
                output_ch,
                total_frames,
                |f| (f.clamp(-1.0, 1.0) * i16::MAX as f32) as i16,
            )?,
            SampleFormat::U16 => build_stream::<u16>(
                &device,
                &stream_config,
                samples,
                frame_arc,
                playing_cb,
                decoded_ch,
                output_ch,
                total_frames,
                |f| ((f + 1.0) * 0.5 * u16::MAX as f32) as u16,
            )?,
            other => return Err(OutputError::UnsupportedFormat(other)),
        };

        // Start the stream immediately; audio output is silence until play() is called.
        stream.play()?;
        info!("audio stream started");

        Ok(Self {
            _stream: stream,
            cursor,
            playing,
        })
    }

    pub fn play(&self) {
        self.playing.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.playing.store(false, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        // Order matters: stop playing before resetting position so the
        // callback does not advance the cursor past zero.
        self.playing.store(false, Ordering::Release);
        self.cursor.reset();
    }

    pub fn seek(&self, pos: Duration) {
        self.cursor.seek(pos);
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
        self.playing.store(false, Ordering::Relaxed);
        debug!("audio output dropped");
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Try to find a supported config that matches the decoded file's sample rate.
/// Falls back to the device default if nothing matches.
fn choose_config(
    device: &cpal::Device,
    preferred_rate: u32,
) -> Result<SupportedStreamConfig, OutputError> {
    let sr = SampleRate(preferred_rate);

    // Prefer F32 at the exact sample rate, then any format at that rate.
    let matched = device
        .supported_output_configs()?
        .filter(|c| c.min_sample_rate() <= sr && sr <= c.max_sample_rate())
        .min_by_key(|c| if c.sample_format() == SampleFormat::F32 { 0u8 } else { 1 });

    if let Some(range) = matched {
        return Ok(range.with_sample_rate(sr));
    }

    warn!(
        preferred_rate,
        "no config supports requested sample rate, falling back to device default"
    );
    Ok(device.default_output_config()?)
}

/// Build a typed cpal output stream. `convert` maps our f32 source sample to
/// the output sample type T. This is the lock-free hot path.
fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: Arc<Vec<f32>>,
    position: Arc<AtomicUsize>,
    playing: Arc<AtomicBool>,
    decoded_ch: usize,
    output_ch: usize,
    total_frames: usize,
    convert: fn(f32) -> T,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample + Send + 'static,
{
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            if !playing.load(Ordering::Relaxed) {
                for s in data.iter_mut() {
                    *s = convert(0.0);
                }
                return;
            }

            let pos = position.load(Ordering::Relaxed);
            let frames_out = data.len() / output_ch;

            for (frame_i, out_frame) in data.chunks_mut(output_ch).enumerate() {
                let src_frame = pos + frame_i;
                let src_base = src_frame * decoded_ch;

                for (ch_i, out_sample) in out_frame.iter_mut().enumerate() {
                    let f = if src_frame >= total_frames {
                        0.0_f32
                    } else {
                        // Clamp channel index: duplicates for upmix, drops for downmix.
                        let src_ch = ch_i.min(decoded_ch - 1);
                        samples[src_base + src_ch]
                    };
                    *out_sample = convert(f);
                }
            }

            let new_pos = (pos + frames_out).min(total_frames);
            position.store(new_pos, Ordering::Relaxed);

            if new_pos >= total_frames {
                playing.store(false, Ordering::Relaxed);
            }
        },
        |e| tracing::error!(err = %e, "audio stream error"),
        None,
    )
}

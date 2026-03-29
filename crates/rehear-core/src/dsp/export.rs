//! Offline WAV export with pitch/tempo/loop/stem support.
//!
//! Drives the rubberband stretcher in realtime mode offline -- no real-time
//! constraints, so we pump it as fast as the CPU allows.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;
use tracing::info;

use crate::audio::decoder::{decode_file, DecodeError};
use crate::dsp::click::generate_clicks;
use crate::dsp::stems::StemPaths;
use crate::dsp::stretch::{semitones_to_ratio, PitchTempoProcessor, MAX_BLOCK};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CountInConfig {
    pub bars: u8,
    pub bpm: f64,
    pub beats_per_bar: u8,
}

#[derive(Debug, Clone)]
pub struct StemMixConfig {
    pub paths: StemPaths,
    /// Per-stem volume 0.0-1.0. Index: 0=Vocals 1=Drums 2=Bass 3=Other.
    pub volumes: [f32; 4],
    /// Per-stem mute flags.
    pub muted: [bool; 4],
}

#[derive(Debug, Clone)]
pub struct ExportConfig {
    pub pitch_shift: i8,
    /// Output/input time ratio (same convention as rubberband). 1.0 = original tempo.
    pub tempo_ratio: f64,
    pub loop_region: Option<(Duration, Duration)>,
    /// Number of loop repetitions (only used when loop_region is Some).
    pub loop_repetitions: u32,
    /// Silence gap between loop repetitions in milliseconds.
    pub loop_delay_ms: u32,
    pub count_in: Option<CountInConfig>,
    pub stem_mix: Option<StemMixConfig>,
}

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("decode error: {0}")]
    Decode(#[from] DecodeError),
    #[error("WAV write error: {0}")]
    Wav(#[from] hound::Error),
    #[error("task error: {0}")]
    Task(String),
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Export the current playback configuration to a WAV file.
///
/// Progress is written to `progress` as f32 bits (0.0..=1.0) and can be
/// read by a 30 Hz UI poller. The progress reaches 1.0 when done.
pub async fn export_track(
    source_path: PathBuf,
    config: ExportConfig,
    output_path: PathBuf,
    progress: Arc<AtomicU32>,
) -> Result<(), ExportError> {
    tokio::task::spawn_blocking(move || {
        export_blocking(&source_path, &config, &output_path, &progress)
    })
    .await
    .map_err(|e| ExportError::Task(e.to_string()))??;
    Ok(())
}

// ---------------------------------------------------------------------------
// Blocking implementation
// ---------------------------------------------------------------------------

fn export_blocking(
    source_path: &Path,
    config: &ExportConfig,
    output_path: &Path,
    progress: &AtomicU32,
) -> Result<(), ExportError> {
    // --- Gather audio samples ------------------------------------------------
    let (samples, sample_rate, channels) = if let Some(stem_mix) = &config.stem_mix {
        decode_and_mix_stems(stem_mix)?
    } else {
        let audio = decode_file(source_path)?;
        let sr = audio.sample_rate;
        let ch = audio.channels as usize;
        // Arc clone is cheap
        let s = (*audio.samples).clone();
        (s, sr, ch)
    };

    info!(
        sample_rate,
        channels,
        samples = samples.len(),
        "export: audio ready"
    );

    // --- WAV writer ----------------------------------------------------------
    let spec = hound::WavSpec {
        channels: channels as u16,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(output_path, spec)?;

    // --- Count-in clicks (written raw, no rubberband stretch) ----------------
    if let Some(ci) = &config.count_in {
        let clicks = generate_clicks(ci.bpm, ci.bars, ci.beats_per_bar, sample_rate);
        // clicks is mono -- duplicate to all channels
        for s in &clicks {
            for _ in 0..channels {
                write_f32_as_i16(&mut writer, *s)?;
            }
        }
    }

    // --- Determine segments to export ----------------------------------------
    let total_frames = samples.len() / channels;

    if let Some((loop_start, loop_end)) = config.loop_region {
        let start_frame = duration_to_frame(loop_start, sample_rate).min(total_frames);
        let end_frame = duration_to_frame(loop_end, sample_rate).min(total_frames);
        if end_frame <= start_frame {
            // Degenerate loop: fall back to full track
            let mut rb = make_rb(config, sample_rate, channels);
            process_segment(
                &samples,
                channels,
                0,
                total_frames,
                &mut rb,
                &mut writer,
                0,
                total_frames,
                progress,
            )?;
        } else {
            let seg_frames = end_frame - start_frame;
            let reps = config.loop_repetitions.max(1) as usize;
            let delay_frames =
                (config.loop_delay_ms as u64 * sample_rate as u64 / 1000) as usize;
            let total_input_frames = seg_frames * reps;

            let mut rb = make_rb(config, sample_rate, channels);
            let mut processed_so_far = 0usize;

            for rep in 0..reps {
                if rep > 0 {
                    // Write silence gap (unprocessed through rubberband)
                    for _ in 0..delay_frames * channels {
                        write_f32_as_i16(&mut writer, 0.0)?;
                    }
                    // Reset rubberband for a clean segment start
                    rb.reset();
                    rb.prime();
                }

                process_segment(
                    &samples,
                    channels,
                    start_frame,
                    end_frame,
                    &mut rb,
                    &mut writer,
                    processed_so_far,
                    total_input_frames,
                    progress,
                )?;
                processed_so_far += seg_frames;
            }
        }
    } else {
        // No loop: export the full track
        let mut rb = make_rb(config, sample_rate, channels);
        process_segment(
            &samples,
            channels,
            0,
            total_frames,
            &mut rb,
            &mut writer,
            0,
            total_frames,
            progress,
        )?;
    }

    writer.finalize()?;
    progress.store(f32::to_bits(1.0), Ordering::Relaxed);
    info!(?output_path, "export complete");
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn make_rb(config: &ExportConfig, sample_rate: u32, channels: usize) -> PitchTempoProcessor {
    let mut rb = PitchTempoProcessor::new(sample_rate, channels);
    rb.set_pitch_scale(semitones_to_ratio(config.pitch_shift));
    rb.set_time_ratio(config.tempo_ratio);
    rb.prime();
    rb
}

/// Feed frames `[start_frame, end_frame)` from interleaved `samples` through
/// `rb`, writing all output to `writer`. Updates `progress` as a fraction of
/// `total_input_frames` (accumulated across calls via `frames_already_done`).
#[allow(clippy::too_many_arguments)]
fn process_segment(
    samples: &[f32],
    channels: usize,
    start_frame: usize,
    end_frame: usize,
    rb: &mut PitchTempoProcessor,
    writer: &mut hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    frames_already_done: usize,
    total_input_frames: usize,
    progress: &AtomicU32,
) -> Result<(), ExportError> {
    let mut frame_pos = start_frame;

    loop {
        // How many more frames rubberband wants right now
        let wanted = rb.samples_required().min(MAX_BLOCK);
        let remaining = end_frame.saturating_sub(frame_pos);

        if remaining == 0 && wanted > 0 {
            // Signal end-of-input: feed silence marked as final
            let n = wanted.min(MAX_BLOCK);
            for ch_buf in rb.in_bufs.iter_mut() {
                ch_buf[..n].fill(0.0);
            }
            rb.process(n, true);
        } else if remaining > 0 && wanted > 0 {
            let n = wanted.min(remaining);
            let is_final = (frame_pos + n) >= end_frame;
            // Deinterleave into rubberband input buffers
            for f in 0..n {
                let interleaved_off = (frame_pos + f) * channels;
                for c in 0..channels {
                    rb.in_bufs[c][f] = samples[interleaved_off + c];
                }
            }
            rb.process(n, is_final);
            frame_pos += n;

            // Update progress
            let done = frames_already_done + (frame_pos - start_frame);
            let frac = if total_input_frames > 0 {
                (done as f32 / total_input_frames as f32).clamp(0.0, 0.99)
            } else {
                0.0
            };
            progress.store(f32::to_bits(frac), Ordering::Relaxed);
        }

        // Drain all available output
        loop {
            let avail = rb.available();
            if avail == 0 {
                break;
            }
            let n = avail.min(MAX_BLOCK);
            let got = rb.retrieve(n);
            // Reinterleave and write
            for f in 0..got {
                for c in 0..channels {
                    write_f32_as_i16(writer, rb.out_bufs[c][f])?;
                }
            }
        }

        // Done when we've consumed all input and rubberband is drained
        if frame_pos >= end_frame && rb.available() == 0 {
            break;
        }

        // Guard against rubberband not requesting more input after final flag
        if frame_pos >= end_frame && wanted == 0 {
            // Force a zero-sample process call to flush remaining latency
            rb.process(0, true);
            // Drain once more
            loop {
                let avail = rb.available();
                if avail == 0 {
                    break;
                }
                let n = avail.min(MAX_BLOCK);
                let got = rb.retrieve(n);
                for f in 0..got {
                    for c in 0..channels {
                        write_f32_as_i16(writer, rb.out_bufs[c][f])?;
                    }
                }
            }
            break;
        }
    }

    Ok(())
}

/// Decode and mix stem audio into a single interleaved f32 buffer.
///
/// Unmuted stems are summed with their per-stem volume. If all stems are
/// muted, the result is silence.
fn decode_and_mix_stems(
    mix: &StemMixConfig,
) -> Result<(Vec<f32>, u32, usize), ExportError> {
    let paths = mix.paths.as_array();
    let mut mixed: Option<(Vec<f32>, u32, usize)> = None;

    for (idx, path) in paths.iter().enumerate() {
        if mix.muted[idx] {
            continue;
        }
        let vol = mix.volumes[idx];
        let audio = decode_file(path)?;
        let sr = audio.sample_rate;
        let ch = audio.channels as usize;

        match mixed.as_mut() {
            None => {
                let scaled: Vec<f32> = audio.samples.iter().map(|s| s * vol).collect();
                mixed = Some((scaled, sr, ch));
            }
            Some((buf, _, _)) => {
                // Mix in, aligning lengths
                let len = buf.len().min(audio.samples.len());
                for i in 0..len {
                    buf[i] += audio.samples[i] * vol;
                }
            }
        }
    }

    // If everything was muted, fall back to silence using the first stem's format
    if mixed.is_none() {
        let audio = decode_file(paths[0])?;
        let len = audio.samples.len();
        let sr = audio.sample_rate;
        let ch = audio.channels as usize;
        return Ok((vec![0.0f32; len], sr, ch));
    }

    Ok(mixed.unwrap())
}

#[inline]
fn write_f32_as_i16(
    writer: &mut hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    sample: f32,
) -> Result<(), hound::Error> {
    let s = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
    writer.write_sample(s)
}

fn duration_to_frame(d: Duration, sample_rate: u32) -> usize {
    (d.as_secs_f64() * sample_rate as f64).round() as usize
}

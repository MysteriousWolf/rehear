//! Count-in click track generation.
//!
//! Each click is a short sine burst (30 ms) with a fast exponential-decay
//! envelope. Downbeats (first beat of each bar) use a higher pitch and
//! louder amplitude to help the musician feel the bar boundary.

use std::f32::consts::PI;

use tracing::info;

// Downbeat: 1200 Hz, amplitude 0.8
const DOWNBEAT_FREQ: f32 = 1200.0;
const DOWNBEAT_AMP: f32 = 0.8;

// Regular beat: 800 Hz, amplitude 0.5
const BEAT_FREQ: f32 = 800.0;
const BEAT_AMP: f32 = 0.5;

// Click duration and decay time constant (seconds).
const CLICK_DUR: f32 = 0.030; // 30 ms burst
const DECAY_TAU: f32 = 0.008; // τ = 8 ms -> down to ~7 % at burst end

/// Generate `bars * beats_per_bar` click sounds timed to `bpm` at `sample_rate`.
///
/// Returns mono f32 PCM at the requested sample rate. The duration is exactly
/// `bars` bars at the given tempo with no trailing silence.
///
/// Beats within the buffer:
/// - Beat 1 of every bar: `DOWNBEAT_FREQ` at `DOWNBEAT_AMP`
/// - All other beats: `BEAT_FREQ` at `BEAT_AMP`
pub fn generate_clicks(bpm: f64, bars: u8, beats_per_bar: u8, sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate as f64;
    let beat_samples = (sr * 60.0 / bpm).round() as usize;
    let click_len = (sr * CLICK_DUR as f64).round() as usize;
    let total_beats = bars as usize * beats_per_bar as usize;
    let total_samples = total_beats * beat_samples;

    info!(
        bars,
        beats_per_bar, bpm, sample_rate, total_samples, "generating count-in clicks"
    );

    let mut out = vec![0.0f32; total_samples];

    for beat in 0..total_beats {
        let is_downbeat = beat % beats_per_bar as usize == 0;
        let freq = if is_downbeat {
            DOWNBEAT_FREQ
        } else {
            BEAT_FREQ
        };
        let amp = if is_downbeat { DOWNBEAT_AMP } else { BEAT_AMP };
        let start = beat * beat_samples;

        // Clamp click to available samples (last beat might be near end).
        let end = (start + click_len).min(total_samples);
        for i in 0..(end - start) {
            let t = i as f32 / sample_rate as f32;
            let env = (-t / DECAY_TAU).exp();
            out[start + i] += amp * env * (2.0 * PI * freq * t).sin();
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_matches_bpm() {
        let sr = 44100u32;
        let bpm = 120.0;
        let bars = 2u8;
        let beats = 4u8;
        let samples = generate_clicks(bpm, bars, beats, sr);
        // Expected: 2 bars * 4 beats/bar * (44100/2) samples/beat = 176400
        let expected = (bars as usize * beats as usize) * (sr as f64 * 60.0 / bpm) as usize;
        assert_eq!(samples.len(), expected, "click track length mismatch");
    }

    #[test]
    fn downbeat_is_louder_than_regular_beat() {
        let sr = 44100u32;
        let samples = generate_clicks(120.0, 1, 4, sr);
        let beat_period = (sr as f64 * 60.0 / 120.0) as usize;
        // Peak of downbeat (beat 0)
        let peak_down = samples[0..click_samples(sr)]
            .iter()
            .map(|s| s.abs())
            .fold(0.0f32, f32::max);
        // Peak of second beat
        let peak_reg = samples[beat_period..beat_period + click_samples(sr)]
            .iter()
            .map(|s| s.abs())
            .fold(0.0f32, f32::max);
        assert!(
            peak_down > peak_reg,
            "downbeat ({peak_down}) should be louder than regular beat ({peak_reg})"
        );
    }

    fn click_samples(sr: u32) -> usize {
        (sr as f64 * CLICK_DUR as f64).round() as usize
    }
}

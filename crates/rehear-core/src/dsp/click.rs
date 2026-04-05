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

/// Generate a click track aligned to an existing song timeline.
///
/// `beat_offset_secs` is the time of beat index 0 relative to track start.
/// `downbeat_phase` indicates which beat index modulo `beats_per_bar` should
/// be accented as the bar start.
pub fn generate_click_track(
    total_duration_secs: f64,
    bpm: f64,
    beats_per_bar: u8,
    sample_rate: u32,
    beat_offset_secs: f64,
    downbeat_phase: u8,
) -> Vec<f32> {
    if total_duration_secs <= 0.0 || bpm <= 0.0 || beats_per_bar == 0 {
        return Vec::new();
    }

    let sr = sample_rate as f64;
    let beat_samples = (sr * 60.0 / bpm).round() as usize;
    let click_len = (sr * CLICK_DUR as f64).round() as usize;
    let total_samples = (total_duration_secs * sr).ceil().max(1.0) as usize;
    let start_sample = (beat_offset_secs.max(0.0) * sr).round() as usize;
    let beats_per_bar = beats_per_bar as usize;
    let downbeat_phase = downbeat_phase as usize % beats_per_bar;

    let mut out = vec![0.0f32; total_samples];
    let mut beat_idx = 0usize;
    let mut click_start = start_sample;

    while click_start < total_samples {
        let is_downbeat = (beat_idx + beats_per_bar - downbeat_phase) % beats_per_bar == 0;
        let freq = if is_downbeat {
            DOWNBEAT_FREQ
        } else {
            BEAT_FREQ
        };
        let amp = if is_downbeat { DOWNBEAT_AMP } else { BEAT_AMP };

        let end = (click_start + click_len).min(total_samples);
        for i in 0..(end - click_start) {
            let t = i as f32 / sample_rate as f32;
            let env = (-t / DECAY_TAU).exp();
            out[click_start + i] += amp * env * (2.0 * PI * freq * t).sin();
        }

        beat_idx += 1;
        click_start = start_sample + beat_idx * beat_samples;
    }

    out
}

/// Generate a click track from explicit beat and downbeat event times.
///
/// Event times are expressed in source-track seconds. This supports tempo drift
/// and local tempo changes as long as the beat tracker emits those events.
pub fn generate_click_track_from_events(
    total_duration_secs: f64,
    sample_rate: u32,
    beat_times: &[f64],
    downbeat_times: &[f64],
) -> Vec<f32> {
    if total_duration_secs <= 0.0 || sample_rate == 0 || beat_times.is_empty() {
        return Vec::new();
    }

    let sr = sample_rate as f64;
    let click_len = (sr * CLICK_DUR as f64).round() as usize;
    let total_samples = (total_duration_secs * sr).ceil().max(1.0) as usize;
    let mut out = vec![0.0f32; total_samples];
    let tolerance_secs = estimated_event_tolerance(beat_times);

    for &beat_time in beat_times {
        if !(0.0..=total_duration_secs).contains(&beat_time) {
            continue;
        }
        let is_downbeat = downbeat_times
            .iter()
            .any(|&downbeat| (downbeat - beat_time).abs() <= tolerance_secs);
        let freq = if is_downbeat {
            DOWNBEAT_FREQ
        } else {
            BEAT_FREQ
        };
        let amp = if is_downbeat { DOWNBEAT_AMP } else { BEAT_AMP };
        let start = (beat_time * sr).round() as usize;
        let end = (start + click_len).min(total_samples);
        for i in 0..(end.saturating_sub(start)) {
            let t = i as f32 / sample_rate as f32;
            let env = (-t / DECAY_TAU).exp();
            out[start + i] += amp * env * (2.0 * PI * freq * t).sin();
        }
    }

    out
}

/// Generate a click track for a multi-section song where each section has its
/// own constant BPM.  Beats are timed from `section.start_secs` at `section.bpm`
/// and downbeat accents continue unbroken across section boundaries.
///
/// Falls back to `generate_click_track` when `sections` is empty.
pub fn generate_click_track_for_sections(
    total_duration_secs: f64,
    sections: &[crate::dsp::analysis::TempoSection],
    beats_per_bar: u8,
    sample_rate: u32,
    beat_offset_secs: f64,
    downbeat_phase: u8,
) -> Vec<f32> {
    if total_duration_secs <= 0.0 || beats_per_bar == 0 {
        return Vec::new();
    }
    if sections.is_empty() {
        return generate_click_track(
            total_duration_secs,
            0.0, // no BPM hint; caller should supply a non-empty sections slice
            beats_per_bar,
            sample_rate,
            beat_offset_secs,
            downbeat_phase,
        );
    }

    let sr = sample_rate as f64;
    let total_samples = (total_duration_secs * sr).ceil().max(1.0) as usize;
    let click_len = (sr * CLICK_DUR as f64).round() as usize;
    let bpb = beats_per_bar as usize;
    let downbeat_phase = downbeat_phase as usize % bpb;
    let mut out = vec![0.0f32; total_samples];
    let mut global_beat_idx: usize = 0;

    for section in sections {
        if section.bpm <= 0.0 { continue; }
        let beat_period = 60.0 / section.bpm;
        let mut beat_time = section.start_secs;

        while beat_time < section.end_secs.min(total_duration_secs) {
            let sample_start = (beat_time * sr).round() as usize;
            if sample_start >= total_samples { break; }

            let is_downbeat = (global_beat_idx + bpb - downbeat_phase) % bpb == 0;
            let (freq, amp) = if is_downbeat {
                (DOWNBEAT_FREQ, DOWNBEAT_AMP)
            } else {
                (BEAT_FREQ, BEAT_AMP)
            };
            let end = (sample_start + click_len).min(total_samples);
            for i in 0..(end - sample_start) {
                let t = i as f32 / sample_rate as f32;
                let env = (-t / DECAY_TAU).exp();
                out[sample_start + i] += amp * env * (2.0 * PI * freq * t).sin();
            }

            global_beat_idx += 1;
            beat_time += beat_period;
        }
    }

    out
}

fn estimated_event_tolerance(beat_times: &[f64]) -> f64 {
    let mut intervals: Vec<f64> = beat_times
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|dt| *dt > 0.05 && *dt < 2.0)
        .collect();
    if intervals.is_empty() {
        return 0.05;
    }
    intervals.sort_by(|a, b| a.total_cmp(b));
    let median = intervals[intervals.len() / 2];
    (median * 0.2).clamp(0.03, 0.12)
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

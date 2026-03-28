//! Audio analysis: BPM detection via onset-strength autocorrelation.
//!
//! Algorithm:
//!   1. Mix interleaved multi-channel audio to mono.
//!   2. Compute RMS energy per 512-sample hop.
//!   3. Onset strength = half-wave-rectified first-order energy difference.
//!   4. Smooth onset signal (3-frame moving average).
//!   5. Normalized autocorrelation over the 40-220 BPM lag range.
//!   6. Pick the lag with the highest score; apply a half-time preference
//!      heuristic to resolve the common "found-the-measure" ambiguity.
//!
//! Only the first 30 s of audio is used; the rest is ignored.
//! Pure Rust -- no external DSP or FFT dependencies required.

use std::path::Path;

use tracing::info;

/// Estimate the BPM of `samples` (interleaved, `channels` wide) at `sample_rate`.
///
/// Returns `None` when the signal is silent, too short, or the detected period
/// falls outside the 40-220 BPM range.
pub fn detect_bpm(samples: &[f32], channels: usize, sample_rate: u32) -> Option<f64> {
    if samples.is_empty() || channels == 0 || sample_rate == 0 {
        return None;
    }

    const HOP: usize = 512;
    const BPM_MIN: f64 = 40.0;
    const BPM_MAX: f64 = 220.0;
    const ANALYSIS_SECS: f64 = 30.0;

    let sr = sample_rate as f64;
    let hops_per_sec = sr / HOP as f64;

    // Use the first ANALYSIS_SECS seconds only.
    let max_samples = ((ANALYSIS_SECS * sr) as usize) * channels;
    let samples = &samples[..max_samples.min(samples.len())];

    // 1. Mix to mono (average all channels per sample frame).
    let total_frames = samples.len() / channels;
    if total_frames < HOP * 4 {
        return None; // too short
    }
    let mono: Vec<f64> = (0..total_frames)
        .map(|i| {
            let base = i * channels;
            let sum: f64 = samples[base..base + channels]
                .iter()
                .map(|&s| s as f64)
                .sum();
            sum / channels as f64
        })
        .collect();

    // 2. RMS energy per non-overlapping hop.
    let energy: Vec<f64> = mono
        .chunks(HOP)
        .filter(|c| !c.is_empty())
        .map(|c| {
            let rms = c.iter().map(|&s| s * s).sum::<f64>() / c.len() as f64;
            rms.sqrt()
        })
        .collect();

    if energy.len() < 8 {
        return None;
    }

    // Check the signal is not silence.
    let mean_energy = energy.iter().sum::<f64>() / energy.len() as f64;
    if mean_energy < 1e-6 {
        return None;
    }

    // 3. Onset strength: half-wave-rectified first-order difference.
    let onset: Vec<f64> = energy
        .windows(2)
        .map(|w| (w[1] - w[0]).max(0.0))
        .collect();

    // 4. Smooth with a 3-frame moving average.
    let n = onset.len();
    let smoothed: Vec<f64> = (0..n)
        .map(|i| {
            let lo = i.saturating_sub(1);
            let hi = (i + 2).min(n);
            let count = (hi - lo) as f64;
            onset[lo..hi].iter().sum::<f64>() / count
        })
        .collect();

    // 5. Autocorrelation over the BPM lag range.
    let lag_min = ((hops_per_sec * 60.0 / BPM_MAX).ceil() as usize).max(1);
    let lag_max = (hops_per_sec * 60.0 / BPM_MIN).floor() as usize;

    if lag_max >= n {
        return None;
    }

    // Normalized autocorrelation: divide by window length to compare across lags.
    let autocorr = |lag: usize| -> f64 {
        if lag == 0 || lag >= n {
            return f64::NEG_INFINITY;
        }
        let len = n - lag;
        smoothed[..len]
            .iter()
            .zip(&smoothed[lag..])
            .map(|(&a, &b)| a * b)
            .sum::<f64>()
            / len as f64
    };

    let mut best_lag = lag_min;
    let mut best_score = f64::NEG_INFINITY;
    for lag in lag_min..=lag_max {
        let s = autocorr(lag);
        if s > best_score {
            best_score = s;
            best_lag = lag;
        }
    }

    if best_score <= 0.0 {
        return None;
    }

    // 6. Half-time preference heuristic.
    //    Detectors often lock onto the measure (2x the beat period) because
    //    the kick-drum energy pattern repeats every 2 beats.
    //    If the half-period (double BPM) scores at least 75 % as well,
    //    prefer it -- it's more likely to be the beat.
    let half_lag = best_lag / 2;
    if half_lag >= lag_min && half_lag <= lag_max {
        let s = autocorr(half_lag);
        if s >= best_score * 0.75 {
            best_lag = half_lag;
        }
    }

    let bpm = 60.0 * hops_per_sec / best_lag as f64;

    // Final sanity check.
    if bpm < BPM_MIN || bpm > BPM_MAX {
        return None;
    }

    // Round to one decimal place for cleaner display.
    let bpm = (bpm * 10.0).round() / 10.0;
    info!(bpm, "BPM detected");
    Some(bpm)
}

/// Decode `path` and run [`detect_bpm`]. Intended for `spawn_blocking` calls.
pub fn analyze_bpm_from_path(path: &Path) -> Option<f64> {
    let audio = crate::audio::decoder::decode_file(path).ok()?;
    let bpm = detect_bpm(&audio.samples, audio.channels as usize, audio.sample_rate);
    bpm
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_at(freq_hz: f64, dur_secs: f64, sample_rate: u32) -> Vec<f32> {
        let n = (dur_secs * sample_rate as f64) as usize;
        (0..n)
            .map(|i| {
                (2.0 * std::f64::consts::PI * freq_hz * i as f64 / sample_rate as f64).sin()
                    as f32
            })
            .collect()
    }

    /// Generate a simple click-track at a given BPM.
    fn click_track(bpm: f64, dur_secs: f64, sample_rate: u32) -> Vec<f32> {
        let n = (dur_secs * sample_rate as f64) as usize;
        let mut samples = vec![0.0f32; n];
        let beat_samples = (sample_rate as f64 * 60.0 / bpm) as usize;
        let click_len = (sample_rate as f64 * 0.01) as usize; // 10 ms click
        let mut pos = 0;
        while pos < n {
            for k in 0..click_len {
                if pos + k < n {
                    samples[pos + k] = 1.0;
                }
            }
            pos += beat_samples;
        }
        samples
    }

    #[test]
    fn detects_120_bpm_click_track() {
        let samples = click_track(120.0, 10.0, 44100);
        let bpm = detect_bpm(&samples, 1, 44100).expect("should detect BPM");
        // Allow ±5 BPM tolerance -- autocorrelation resolution is coarse.
        assert!(
            (bpm - 120.0).abs() < 5.0,
            "expected ~120 BPM, got {bpm}"
        );
    }

    #[test]
    fn detects_90_bpm_click_track() {
        let samples = click_track(90.0, 12.0, 44100);
        let bpm = detect_bpm(&samples, 1, 44100).expect("should detect BPM");
        assert!(
            (bpm - 90.0).abs() < 5.0,
            "expected ~90 BPM, got {bpm}"
        );
    }

    #[test]
    fn silent_returns_none() {
        let samples = vec![0.0f32; 44100 * 5];
        assert!(detect_bpm(&samples, 1, 44100).is_none());
    }

    #[test]
    fn pure_sine_no_beats_may_return_anything() {
        // A pure sine has no onset structure -- we don't assert a specific BPM,
        // just that it doesn't panic.
        let samples = sine_at(440.0, 10.0, 44100);
        let _ = detect_bpm(&samples, 1, 44100);
    }

    #[test]
    fn multichannel_stereo_click_track() {
        let mono = click_track(120.0, 10.0, 44100);
        // Interleave as stereo (same signal on both channels).
        let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
        let bpm = detect_bpm(&stereo, 2, 44100).expect("should detect BPM");
        assert!((bpm - 120.0).abs() < 5.0, "expected ~120 BPM, got {bpm}");
    }
}

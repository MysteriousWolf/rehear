//! Audio analysis: tempo and beat-grid estimation via onset-strength autocorrelation.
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
//! Whole-track analysis is preferred when available.
//! Pure Rust -- no external DSP or FFT dependencies required.

use aubio::{OnsetMode, Tempo};
use serde::{Deserialize, Serialize};
use tracing::info;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RhythmBackend {
    Native,
    BeatThis,
    BeatNet,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RhythmAnalysis {
    pub bpm: f64,
    /// Seconds from track start to the first detected beat on the internal grid.
    pub beat_offset_secs: f64,
    /// Beats per bar used when promoting beat lines to bar lines.
    pub beats_per_bar: u8,
    /// Beat phase whose members are treated as downbeats / bar starts.
    pub downbeat_phase: u8,
    /// Explicit beat locations in seconds when available.
    #[serde(default)]
    pub beat_times: Vec<f64>,
    /// Explicit downbeat / bar-start locations in seconds when available.
    #[serde(default)]
    pub downbeat_times: Vec<f64>,
    pub backend: RhythmBackend,
    /// Sections of significantly different tempo (only populated when drastic changes detected).
    #[serde(default)]
    pub tempo_sections: Vec<TempoSection>,
}

/// A contiguous passage with a distinct, stable tempo.
/// Only emitted when adjacent sections differ by >12 % in BPM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TempoSection {
    pub start_secs: f64,
    pub end_secs: f64,
    pub bpm: f64,
}

const HOP: usize = 512;
const BPM_MIN: f64 = 40.0;
const BPM_MAX: f64 = 220.0;
const GRID_CANDIDATES: usize = 8;
const TEMPO_BUF_SIZE: usize = 1024;
const TEMPO_HOP_SIZE: usize = 512;

#[derive(Debug, Clone)]
struct BeatTrack {
    beats: Vec<f64>,
    bpm: Option<f64>,
    confidence: f64,
}

/// Estimate the BPM of `samples` (interleaved, `channels` wide) at `sample_rate`.
///
/// Returns `None` when the signal is silent, too short, or the detected period
/// falls outside the 40-220 BPM range.
pub fn detect_bpm(samples: &[f32], channels: usize, sample_rate: u32) -> Option<f64> {
    if samples.is_empty() || channels == 0 || sample_rate == 0 {
        return None;
    }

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

    let (smoothed, hops_per_sec) = build_onset_envelope(&mono, sample_rate)?;
    let beat_track = detect_beat_track(
        &mono.iter().map(|v| *v as f32).collect::<Vec<_>>(),
        sample_rate,
    );
    let bpm = choose_bpm_candidate(&smoothed, hops_per_sec, beat_track.as_ref(), sample_rate)?;
    info!(bpm, "BPM detected");
    Some(bpm)
}

/// Analyze mono waveform samples and estimate a beat/bar grid.
pub fn analyze_rhythm(
    mono_samples: &[f32],
    sample_rate: u32,
    beats_per_bar_hint: Option<u8>,
) -> Option<RhythmAnalysis> {
    if mono_samples.is_empty() || sample_rate == 0 {
        return None;
    }

    let mono: Vec<f64> = mono_samples.iter().copied().map(f64::from).collect();
    let (smoothed, hops_per_sec) = build_onset_envelope(&mono, sample_rate)?;
    let beat_track = detect_beat_track(mono_samples, sample_rate);
    let bpm = choose_bpm_candidate(&smoothed, hops_per_sec, beat_track.as_ref(), sample_rate)?;
    let beats_per_bar = beats_per_bar_hint.unwrap_or(4).clamp(1, 12);
    let beat_lag = ((hops_per_sec * 60.0 / bpm).round() as usize).max(1);
    let beat_offset_hops = beat_track
        .as_ref()
        .and_then(|track| estimate_offset_hops_from_beats(&track.beats, bpm, sample_rate))
        .map(|seed| refine_beat_offset_around_seed(&smoothed, beat_lag, seed))
        .unwrap_or_else(|| estimate_beat_offset(&smoothed, beat_lag));
    let downbeat_phase =
        estimate_downbeat_phase(&smoothed, beat_lag, beat_offset_hops, beats_per_bar);
    let beat_offset_secs = beat_offset_hops as f64 * HOP as f64 / sample_rate as f64;

    info!(
        bpm,
        beat_offset_secs, beats_per_bar, downbeat_phase, "rhythm grid detected"
    );

    let beat_times = beat_track
        .as_ref()
        .map(|track| track.beats.clone())
        .unwrap_or_default();
    let track_dur = mono_samples.len() as f64 / sample_rate as f64;
    let tempo_sections = detect_tempo_sections(&beat_times, track_dur);

    Some(RhythmAnalysis {
        bpm,
        beat_offset_secs,
        beats_per_bar,
        downbeat_phase,
        beat_times,
        downbeat_times: Vec::new(),
        backend: RhythmBackend::Native,
        tempo_sections,
    })
}

/// Analyze beat phase / downbeat using a caller-provided BPM.
pub fn analyze_rhythm_with_bpm(
    mono_samples: &[f32],
    sample_rate: u32,
    bpm: f64,
    beats_per_bar_hint: Option<u8>,
) -> Option<RhythmAnalysis> {
    if mono_samples.is_empty() || sample_rate == 0 || !(BPM_MIN..=400.0).contains(&bpm) {
        return None;
    }

    let mono: Vec<f64> = mono_samples.iter().copied().map(f64::from).collect();
    let (smoothed, hops_per_sec) = build_onset_envelope(&mono, sample_rate)?;
    let beat_lag = ((hops_per_sec * 60.0 / bpm).round() as usize).max(1);
    let beats_per_bar = beats_per_bar_hint.unwrap_or(4).clamp(1, 12);
    let beat_track = detect_beat_track(mono_samples, sample_rate);
    let beat_offset_hops = beat_track
        .as_ref()
        .and_then(|track| estimate_offset_hops_from_beats(&track.beats, bpm, sample_rate))
        .map(|seed| refine_beat_offset_around_seed(&smoothed, beat_lag, seed))
        .unwrap_or_else(|| estimate_beat_offset(&smoothed, beat_lag));
    let downbeat_phase =
        estimate_downbeat_phase(&smoothed, beat_lag, beat_offset_hops, beats_per_bar);
    let beat_offset_secs = beat_offset_hops as f64 * HOP as f64 / sample_rate as f64;

    let beat_times = beat_track
        .as_ref()
        .map(|track| track.beats.clone())
        .unwrap_or_default();
    let track_dur = mono_samples.len() as f64 / sample_rate as f64;
    let tempo_sections = detect_tempo_sections(&beat_times, track_dur);

    Some(RhythmAnalysis {
        bpm: (bpm * 10.0).round() / 10.0,
        beat_offset_secs,
        beats_per_bar,
        downbeat_phase,
        beat_times,
        downbeat_times: Vec::new(),
        backend: RhythmBackend::Native,
        tempo_sections,
    })
}

fn detect_beat_track(mono_samples: &[f32], sample_rate: u32) -> Option<BeatTrack> {
    if mono_samples.is_empty() || sample_rate == 0 {
        return None;
    }

    let mut best: Option<(BeatTrack, f64)> = None;
    for &(mode, threshold) in &[
        (OnsetMode::SpecFlux, 0.18f32),
        (OnsetMode::SpecFlux, 0.30f32),
        (OnsetMode::Hfc, 0.18f32),
        (OnsetMode::Hfc, 0.30f32),
    ] {
        let Some(track) = detect_beat_track_with_mode(mono_samples, sample_rate, mode, threshold)
        else {
            continue;
        };
        let score = beat_track_quality_score(&track);
        match best {
            Some((_, best_score)) if best_score >= score => {}
            _ => best = Some((track, score)),
        }
    }

    best.map(|(track, _)| track)
}

fn detect_beat_track_with_mode(
    mono_samples: &[f32],
    sample_rate: u32,
    mode: OnsetMode,
    threshold: f32,
) -> Option<BeatTrack> {
    let mut tempo = Tempo::new(mode, TEMPO_BUF_SIZE, TEMPO_HOP_SIZE, sample_rate).ok()?;
    tempo.set_silence(-40.0);
    tempo.set_threshold(threshold);

    let mut beats = Vec::new();
    let mut i = 0usize;
    while i < mono_samples.len() {
        let end = (i + TEMPO_HOP_SIZE).min(mono_samples.len());
        let mut frame = vec![0.0f32; TEMPO_HOP_SIZE];
        frame[..end - i].copy_from_slice(&mono_samples[i..end]);
        let detected = tempo.do_result(&frame).ok()?;
        if detected > 0.0 {
            let beat_time = tempo.get_last_s() as f64;
            if beat_time.is_finite() {
                beats.push(beat_time);
            }
        }
        i += TEMPO_HOP_SIZE;
    }

    if beats.is_empty() {
        return None;
    }

    Some(BeatTrack {
        beats,
        bpm: valid_bpm(tempo.get_bpm() as f64),
        confidence: (tempo.get_confidence() as f64).max(0.0),
    })
}

fn beat_track_quality_score(track: &BeatTrack) -> f64 {
    let coverage = track.beats.len().min(64) as f64 / 64.0;
    let confidence = track.confidence.min(1.0);
    let stability = track
        .bpm
        .map(|bpm| 1.0 + beat_interval_fit_score(&track.beats, bpm))
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    confidence * 0.45 + stability * 0.40 + coverage * 0.15
}

fn bpm_from_beats(beats: &[f64]) -> Option<f64> {
    if beats.len() < 2 {
        return None;
    }

    let mut intervals: Vec<f64> = beats
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|dt| *dt > 0.20 && *dt < 1.5)
        .collect();
    if intervals.is_empty() {
        return None;
    }
    intervals.sort_by(|a, b| a.total_cmp(b));
    let lo = intervals.len() / 10;
    let hi = intervals.len() - lo;
    let trimmed = &intervals[lo.min(intervals.len() - 1)..hi.max(lo + 1)];
    let mean = trimmed.iter().sum::<f64>() / trimmed.len() as f64;
    let median = trimmed[trimmed.len() / 2];
    let period = mean * 0.55 + median * 0.45;
    let bpm = 60.0 / period;
    Some((bpm * 10.0).round() / 10.0)
}

fn choose_bpm_candidate(
    smoothed: &[f64],
    hops_per_sec: f64,
    beat_track: Option<&BeatTrack>,
    sample_rate: u32,
) -> Option<f64> {
    let mut candidates = Vec::new();
    if let Some(bpm) = beat_track.and_then(|track| track.bpm) {
        push_bpm_family(&mut candidates, bpm);
    }
    if let Some(bpm) = beat_track.and_then(|track| bpm_from_beats(&track.beats)) {
        push_bpm_family(&mut candidates, bpm);
    }
    if let Some(bpm) =
        detect_best_lag(smoothed, hops_per_sec).and_then(|lag| lag_to_bpm(lag, hops_per_sec))
    {
        push_bpm_family(&mut candidates, bpm);
    }
    candidates.sort_by(|a, b| a.total_cmp(b));
    candidates.dedup_by(|a, b| (*a - *b).abs() < 0.2);

    let mut best_bpm = None;
    let mut best_score = f64::NEG_INFINITY;
    for bpm in candidates {
        let score = bpm_candidate_score(smoothed, bpm, beat_track, sample_rate);
        if score > best_score {
            best_score = score;
            best_bpm = Some(bpm);
        }
    }
    best_bpm.map(|bpm| (bpm * 10.0).round() / 10.0)
}

fn bpm_candidate_score(
    smoothed: &[f64],
    bpm: f64,
    beat_track: Option<&BeatTrack>,
    sample_rate: u32,
) -> f64 {
    if bpm <= 0.0 || sample_rate == 0 {
        return f64::NEG_INFINITY;
    }

    let hops_per_sec = sample_rate as f64 / HOP as f64;
    let beat_lag = ((hops_per_sec * 60.0 / bpm).round() as usize).max(1);
    let (_, grid_score) = estimate_beat_offset_and_score(smoothed, beat_lag);
    let interval_score = beat_track
        .map(|track| beat_interval_fit_score(&track.beats, bpm))
        .unwrap_or(0.0);
    let detector_score = beat_track
        .and_then(|track| {
            track.bpm.map(|detected_bpm| {
                detector_bpm_proximity_score(detected_bpm, bpm, track.confidence)
            })
        })
        .unwrap_or(0.0);
    grid_score * 0.58 + interval_score * 0.24 + detector_score * 0.18
}

fn beat_interval_fit_score(beats: &[f64], bpm: f64) -> f64 {
    if beats.len() < 2 || bpm <= 0.0 {
        return 0.0;
    }
    let target = 60.0 / bpm;
    let mut err_sum = 0.0;
    let mut count = 0usize;
    for dt in beats.windows(2).map(|w| w[1] - w[0]) {
        if !(0.20..1.5).contains(&dt) {
            continue;
        }
        let ratio = dt / target;
        let nearest = ratio.round().max(1.0);
        let normalized_err = (dt - target * nearest).abs() / target.max(1e-9);
        err_sum += normalized_err;
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        -(err_sum / count as f64)
    }
}

fn detector_bpm_proximity_score(detected_bpm: f64, candidate_bpm: f64, confidence: f64) -> f64 {
    if detected_bpm <= 0.0 || candidate_bpm <= 0.0 {
        return 0.0;
    }

    let log_ratio = (detected_bpm / candidate_bpm).ln().abs();
    let proximity = (1.0 - (log_ratio / std::f64::consts::LN_2).min(1.0)).clamp(0.0, 1.0);
    proximity * confidence.min(1.0)
}

fn push_bpm_family(candidates: &mut Vec<f64>, bpm: f64) {
    for candidate in [bpm * 0.5, bpm, bpm * 2.0] {
        if let Some(candidate) = valid_bpm(candidate) {
            candidates.push(candidate);
        }
    }
}

fn valid_bpm(bpm: f64) -> Option<f64> {
    ((BPM_MIN..=BPM_MAX).contains(&bpm)).then_some((bpm * 10.0).round() / 10.0)
}

fn build_onset_envelope(mono: &[f64], sample_rate: u32) -> Option<(Vec<f64>, f64)> {
    let hops_per_sec = sample_rate as f64 / HOP as f64;
    let energy: Vec<f64> = mono
        .chunks(HOP)
        .filter(|c| !c.is_empty())
        .map(|c| {
            let rms = c.iter().map(|&s| s * s).sum::<f64>() / c.len() as f64;
            rms.sqrt()
        })
        .collect();
    let flux: Vec<f64> = mono
        .chunks(HOP)
        .filter(|c| !c.is_empty())
        .map(|c| {
            c.windows(2)
                .map(|w| (w[1].abs() - w[0].abs()).max(0.0))
                .sum::<f64>()
                / c.len() as f64
        })
        .collect();

    if energy.len() < 8 {
        return None;
    }

    let mean_energy = energy.iter().sum::<f64>() / energy.len() as f64;
    if mean_energy < 1e-6 {
        return None;
    }

    let energy_onset: Vec<f64> = energy.windows(2).map(|w| (w[1] - w[0]).max(0.0)).collect();
    let flux_norm = normalize_envelope(&flux);
    let energy_norm = normalize_envelope(&energy_onset);
    let onset: Vec<f64> = energy_norm
        .iter()
        .zip(flux_norm.iter().skip(1))
        .map(|(e, f)| (e * 0.65 + f * 0.35).max(0.0))
        .collect();
    let n = onset.len();
    if n < 4 {
        return None;
    }

    let smoothed: Vec<f64> = (0..n)
        .map(|i| {
            let lo = i.saturating_sub(2);
            let hi = (i + 3).min(n);
            let local_mean = onset[lo..hi].iter().sum::<f64>() / (hi - lo) as f64;
            (onset[i] * 0.7 + local_mean * 0.3).max(0.0)
        })
        .collect();

    Some((normalize_envelope(&smoothed), hops_per_sec))
}

fn detect_best_lag(smoothed: &[f64], hops_per_sec: f64) -> Option<usize> {
    let n = smoothed.len();
    let lag_min = ((hops_per_sec * 60.0 / BPM_MAX).ceil() as usize).max(1);
    let lag_max = (hops_per_sec * 60.0 / BPM_MIN).floor() as usize;
    if lag_max >= n {
        return None;
    }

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

    let mut candidates: Vec<(usize, f64)> = Vec::new();
    for lag in lag_min..=lag_max {
        let score = autocorr(lag);
        if score.is_finite() {
            candidates.push((lag, score));
        }
    }
    if candidates.is_empty() {
        return None;
    }

    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut expanded: Vec<(usize, f64)> = Vec::new();
    for (lag, score) in candidates.into_iter().take(GRID_CANDIDATES) {
        expanded.push((lag, score));
        let half_lag = lag / 2;
        if half_lag >= lag_min && half_lag <= lag_max {
            expanded.push((half_lag, score * 0.92));
        }
    }
    expanded.sort_by(|a, b| b.1.total_cmp(&a.1));
    expanded.dedup_by_key(|(lag, _)| *lag);
    expanded.truncate(GRID_CANDIDATES);

    let mut best_lag = expanded[0].0;
    let mut best_score = f64::NEG_INFINITY;

    for (lag, corr_score) in expanded {
        let grid_score = estimate_beat_offset_and_score(smoothed, lag).1;
        let tempo_bias = 1.0 / (lag as f64).sqrt();
        let combined = corr_score * 0.72 + grid_score * 0.28 + tempo_bias * 0.015;
        if combined > best_score {
            best_score = combined;
            best_lag = lag;
        }
    }

    if !best_score.is_finite() {
        return None;
    }

    let best_corr = autocorr(best_lag);
    let best_grid = estimate_beat_offset_and_score(smoothed, best_lag).1;
    let half_lag = best_lag / 2;
    if half_lag >= lag_min && half_lag <= lag_max {
        let half_corr = autocorr(half_lag);
        let half_grid = estimate_beat_offset_and_score(smoothed, half_lag).1;
        let half_bias = 1.0 / (half_lag as f64).sqrt();
        let half_combined = (half_corr * 0.92) * 0.72 + half_grid * 0.28 + half_bias * 0.015;
        if half_combined >= best_score * 0.88
            || (half_corr >= best_corr * 0.62 && half_grid >= best_grid * 0.72)
        {
            best_lag = half_lag;
        }
    }

    Some(best_lag)
}

fn lag_to_bpm(best_lag: usize, hops_per_sec: f64) -> Option<f64> {
    let bpm = 60.0 * hops_per_sec / best_lag as f64;
    if !(BPM_MIN..=BPM_MAX).contains(&bpm) {
        return None;
    }
    Some((bpm * 10.0).round() / 10.0)
}

fn estimate_beat_offset(smoothed: &[f64], beat_lag: usize) -> usize {
    estimate_beat_offset_and_score(smoothed, beat_lag).0
}

fn refine_beat_offset_around_seed(smoothed: &[f64], beat_lag: usize, seed: usize) -> usize {
    if beat_lag == 0 {
        return 0;
    }
    let radius = (beat_lag / 8).max(2);
    let start = seed.saturating_sub(radius).min(beat_lag.saturating_sub(1));
    let end = (seed + radius).min(beat_lag.saturating_sub(1));
    let mut best = seed.min(beat_lag.saturating_sub(1));
    let mut best_score = f64::NEG_INFINITY;
    for offset in start..=end {
        let score = grid_alignment_score(smoothed, beat_lag, offset);
        if score > best_score {
            best_score = score;
            best = offset;
        }
    }
    best
}

fn estimate_beat_offset_and_score(smoothed: &[f64], beat_lag: usize) -> (usize, f64) {
    if beat_lag == 0 {
        return (0, f64::NEG_INFINITY);
    }

    let mut best_offset = 0usize;
    let mut best_score = f64::NEG_INFINITY;
    for offset in 0..beat_lag {
        let score = grid_alignment_score(smoothed, beat_lag, offset);
        if score > best_score {
            best_score = score;
            best_offset = offset;
        }
    }
    (best_offset, best_score)
}

fn grid_alignment_score(smoothed: &[f64], beat_lag: usize, offset: usize) -> f64 {
    let mut beat_score = 0.0;
    let mut offbeat_penalty = 0.0;
    let mut count = 0usize;
    let half_lag = (beat_lag / 2).max(1);
    let quarter_lag = (beat_lag / 4).max(1);

    let mut idx = offset;
    while idx < smoothed.len() {
        beat_score += sample_with_window(smoothed, idx as isize, 2);
        offbeat_penalty += sample_with_window(smoothed, (idx + half_lag) as isize, 1) * 0.45;
        offbeat_penalty += sample_with_window(smoothed, (idx + quarter_lag) as isize, 1) * 0.18;
        count += 1;
        idx += beat_lag;
    }

    if count == 0 {
        f64::NEG_INFINITY
    } else {
        (beat_score - offbeat_penalty) / count as f64
    }
}

fn estimate_downbeat_phase(
    smoothed: &[f64],
    beat_lag: usize,
    beat_offset: usize,
    beats_per_bar: u8,
) -> u8 {
    let beats_per_bar = beats_per_bar.max(1) as usize;
    let pattern = match beats_per_bar {
        4 => vec![1.0, 0.28, 0.72, 0.34],
        3 => vec![1.0, 0.42, 0.56],
        2 => vec![1.0, 0.46],
        n => {
            let mut weights = vec![0.40; n];
            weights[0] = 1.0;
            weights
        }
    };

    let mut best_phase = 0usize;
    let mut best_score = f64::NEG_INFINITY;

    for phase in 0..beats_per_bar {
        let mut score = 0.0;
        let mut beat_idx = 0usize;
        let mut idx = beat_offset;
        while idx < smoothed.len() {
            let weight_idx = (beat_idx + beats_per_bar - phase) % beats_per_bar;
            score += sample_with_window(smoothed, idx as isize, 2) * pattern[weight_idx];
            beat_idx += 1;
            idx += beat_lag;
        }

        if score > best_score {
            best_score = score;
            best_phase = phase;
        }
    }

    best_phase as u8
}

fn normalize_envelope(values: &[f64]) -> Vec<f64> {
    if values.is_empty() {
        return Vec::new();
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let var = values
        .iter()
        .map(|v| {
            let d = *v - mean;
            d * d
        })
        .sum::<f64>()
        / values.len() as f64;
    let std = var.sqrt().max(1e-9);
    values
        .iter()
        .map(|v| ((*v - mean) / std).max(0.0))
        .collect()
}

fn sample_with_window(values: &[f64], center: isize, radius: isize) -> f64 {
    let mut score = 0.0;
    let mut weight_sum = 0.0;
    for delta in -radius..=radius {
        let idx = center + delta;
        if idx < 0 || idx as usize >= values.len() {
            continue;
        }
        let weight = (radius + 1 - delta.abs()) as f64;
        score += values[idx as usize] * weight;
        weight_sum += weight;
    }
    if weight_sum > 0.0 {
        score / weight_sum
    } else {
        0.0
    }
}

fn estimate_offset_hops_from_beats(beats: &[f64], bpm: f64, sample_rate: u32) -> Option<usize> {
    if beats.is_empty() || bpm <= 0.0 || sample_rate == 0 {
        return None;
    }

    let beat_period = 60.0 / bpm;
    let (sin_sum, cos_sum) = beats.iter().fold((0.0, 0.0), |(sin_sum, cos_sum), beat| {
        let angle = beat.rem_euclid(beat_period) / beat_period * std::f64::consts::TAU;
        (sin_sum + angle.sin(), cos_sum + angle.cos())
    });
    let mut phase = sin_sum.atan2(cos_sum) / std::f64::consts::TAU * beat_period;
    if phase < 0.0 {
        phase += beat_period;
    }
    Some(((phase * sample_rate as f64) / HOP as f64).round() as usize)
}

/// Segment `beat_times` into passages with a stable tempo using binary
/// segmentation.
///
/// At each recursion step the algorithm searches the whole span for the single
/// split that maximises the IBI contrast between the two halves. The split is
/// accepted only when the contrast exceeds `SPLIT_RATIO` (25 %) and both
/// halves contain at least `MIN_HALF_BEATS` beats. Recursion is bounded by
/// `MAX_BOUNDARIES` so the result has at most 8 tempo changes per song.
///
/// Returns an empty `Vec` when the tempo is essentially constant -- which is
/// the common case for rock/pop.
pub fn detect_tempo_sections(beat_times: &[f64], track_duration_secs: f64) -> Vec<TempoSection> {
    detect_tempo_sections_with_ratio(beat_times, track_duration_secs, 1.40)
}

/// Same as [`detect_tempo_sections`] but with an explicit minimum IBI contrast
/// ratio.  Use a higher value (e.g. 1.40) for noisy / native beat trackers and
/// a lower value (e.g. 1.25) when beat times come from a high-quality ML model.
pub fn detect_tempo_sections_with_ratio(
    beat_times: &[f64],
    track_duration_secs: f64,
    split_ratio: f64,
) -> Vec<TempoSection> {
    // Each half must have at least this many beats (32 at 120 BPM ~ 16 s ~ 8 bars).
    const MIN_HALF_BEATS: usize = 32;
    // At most one tempo change per song (two sections).
    const MAX_BOUNDARIES: usize = 1;

    if beat_times.len() < MIN_HALF_BEATS * 2 + 1 {
        return Vec::new();
    }

    // Median IBI of beat_times[lo..hi] (lo..hi are beat indices, not times).
    fn median_ibi(beats: &[f64]) -> f64 {
        if beats.len() < 2 {
            return 0.0;
        }
        let mut ivs: Vec<f64> = beats
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|dt| (0.15..1.8).contains(dt))
            .collect();
        if ivs.is_empty() {
            return 0.0;
        }
        ivs.sort_by(|a, b| a.total_cmp(b));
        ivs[ivs.len() / 2]
    }

    // Find the split index within beats[offset..offset+len] that maximises the
    // IBI ratio between the left and right halves.  Returns (absolute index,
    // ratio) or None if no valid split exists.
    fn best_split(
        beats: &[f64],
        offset: usize,
        len: usize,
        min_half: usize,
    ) -> Option<(usize, f64)> {
        if len < min_half * 2 + 1 {
            return None;
        }
        let slice = &beats[offset..offset + len];
        let mut best_idx = None;
        let mut best_ratio = 1.0f64;

        for c in min_half..len - min_half {
            let left = median_ibi(&slice[..c]);
            let right = median_ibi(&slice[c..]);
            if left <= 0.0 || right <= 0.0 {
                continue;
            }
            let ratio = (left / right).max(right / left);
            if ratio > best_ratio {
                best_ratio = ratio;
                best_idx = Some(c);
            }
        }
        best_idx.map(|c| (offset + c, best_ratio))
    }

    // Binary segmentation: collect split points sorted by (absolute) position.
    fn segment(
        beats: &[f64],
        offset: usize,
        len: usize,
        min_half: usize,
        threshold: f64,
        remaining: &mut usize,
        out: &mut Vec<usize>,
    ) {
        if *remaining == 0 {
            return;
        }
        let Some((abs_idx, ratio)) = best_split(beats, offset, len, min_half) else {
            return;
        };
        if ratio < threshold {
            return;
        }
        *remaining -= 1;
        out.push(abs_idx);

        let left_len = abs_idx - offset;
        let right_len = len - left_len;
        segment(beats, offset, left_len, min_half, threshold, remaining, out);
        segment(beats, abs_idx, right_len, min_half, threshold, remaining, out);
    }

    let mut split_beats: Vec<usize> = Vec::new();
    let mut remaining = MAX_BOUNDARIES;
    segment(
        beat_times,
        0,
        beat_times.len(),
        MIN_HALF_BEATS,
        split_ratio,
        &mut remaining,
        &mut split_beats,
    );

    if split_beats.is_empty() {
        return Vec::new();
    }

    // Convert split beat indices to section boundaries in time.
    split_beats.sort_unstable();
    let section_starts: Vec<usize> = std::iter::once(0)
        .chain(split_beats.iter().copied())
        .collect();

    let ends: Vec<usize> = section_starts[1..]
        .iter()
        .copied()
        .chain(std::iter::once(beat_times.len()))
        .collect();

    let sections: Vec<TempoSection> = section_starts
        .iter()
        .zip(ends.iter())
        .filter_map(|(&s, &e)| {
            let span = &beat_times[s..e.min(beat_times.len())];
            let med = median_ibi(span);
            if med <= 0.0 {
                return None;
            }
            let bpm = (60.0 / med * 10.0).round() / 10.0;
            let start_secs = beat_times[s];
            let end_secs = if e < beat_times.len() {
                beat_times[e]
            } else {
                track_duration_secs
            };
            Some(TempoSection { start_secs, end_secs, bpm })
        })
        .collect();

    // A x2 / ÷2 ratio between sections is almost always a half-speed detection
    // artifact, not a real tempo change.  Correct the half-time section to 2x
    // so the whole track uses the same BPM, then collapse to a single section.
    if sections.len() == 2 {
        let (bpm0, bpm1) = (sections[0].bpm, sections[1].bpm);
        let ratio = (bpm0 / bpm1).max(bpm1 / bpm0);
        if (ratio - 2.0).abs() < 0.30 {
            let corrected = if bpm0 > bpm1 { bpm0 } else { bpm1 };
            return vec![TempoSection {
                start_secs: sections[0].start_secs,
                end_secs: sections[1].end_secs,
                bpm: corrected,
            }];
        }
    }

    sections
}

/// Correct half-time tracking artifacts in beat and downbeat event lists.
///
/// Beat trackers sometimes enter half-time mode for a passage, emitting beats
/// (and downbeats) at ~2x the normal interval. This function detects gaps
/// between 1.6x and 2.4x the median event period and inserts a midpoint event,
/// restoring the correct density.  Both lists should be passed together so that
/// inserted beats near a skipped bar start are still recognized as downbeats.
///
/// The returned pair is `(beat_times, downbeat_times)` with any gaps filled.
pub fn normalize_beat_events(
    beat_times: &[f64],
    downbeat_times: &[f64],
) -> (Vec<f64>, Vec<f64>) {
    (
        fill_halftime_gaps(beat_times),
        fill_halftime_gaps(downbeat_times),
    )
}

fn fill_halftime_gaps(times: &[f64]) -> Vec<f64> {
    if times.len() < 4 {
        return times.to_vec();
    }
    let median = {
        let mut intervals: Vec<f64> = times
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|dt| (0.10..3.0).contains(dt))
            .collect();
        if intervals.is_empty() {
            return times.to_vec();
        }
        intervals.sort_by(|a, b| a.total_cmp(b));
        intervals[intervals.len() / 2]
    };

    let mut out = Vec::with_capacity(times.len() * 2);
    out.push(times[0]);
    for window in times.windows(2) {
        let gap = window[1] - window[0];
        if gap > median * 1.6 && gap < median * 2.4 {
            out.push(window[0] + gap * 0.5);
        }
        out.push(window[1]);
    }
    out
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
                (2.0 * std::f64::consts::PI * freq_hz * i as f64 / sample_rate as f64).sin() as f32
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
        assert!((bpm - 120.0).abs() < 5.0, "expected ~120 BPM, got {bpm}");
    }

    #[test]
    fn detects_90_bpm_click_track() {
        let samples = click_track(90.0, 12.0, 44100);
        let bpm = detect_bpm(&samples, 1, 44100).expect("should detect BPM");
        assert!((bpm - 90.0).abs() < 5.0, "expected ~90 BPM, got {bpm}");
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

    fn accented_click_track(
        bpm: f64,
        beats_per_bar: u8,
        bars: u8,
        sample_rate: u32,
        offset_secs: f64,
    ) -> Vec<f32> {
        let beat_samples = (sample_rate as f64 * 60.0 / bpm).round() as usize;
        let offset_samples = (offset_secs * sample_rate as f64).round() as usize;
        let total_beats = beats_per_bar as usize * bars as usize;
        let total_samples = offset_samples + total_beats * beat_samples + beat_samples;
        let mut samples = vec![0.0f32; total_samples];

        for beat in 0..total_beats {
            let start = offset_samples + beat * beat_samples;
            let amp = if beat % beats_per_bar as usize == 0 {
                1.0
            } else if beat % beats_per_bar as usize == 2 {
                0.7
            } else {
                0.45
            };
            for i in 0..(sample_rate as usize / 100).max(1) {
                if start + i < samples.len() {
                    samples[start + i] = amp;
                }
            }
        }

        samples
    }

    #[test]
    fn multichannel_stereo_click_track() {
        let mono = click_track(120.0, 10.0, 44100);
        // Interleave as stereo (same signal on both channels).
        let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
        let bpm = detect_bpm(&stereo, 2, 44100).expect("should detect BPM");
        assert!((bpm - 120.0).abs() < 5.0, "expected ~120 BPM, got {bpm}");
    }

    #[test]
    fn detects_rhythm_grid_with_offset_and_downbeat() {
        let sample_rate = 44100;
        let offset_secs = 0.18;
        let samples = accented_click_track(120.0, 4, 12, sample_rate, offset_secs);
        let analysis = analyze_rhythm(&samples, sample_rate, Some(4)).expect("should analyze");

        assert!(
            (analysis.bpm - 120.0).abs() < 5.0,
            "expected ~120 BPM, got {}",
            analysis.bpm
        );
        assert!(
            (analysis.beat_offset_secs - offset_secs).abs() < 0.05,
            "expected beat offset near {offset_secs}, got {}",
            analysis.beat_offset_secs
        );
        assert_eq!(analysis.beats_per_bar, 4);
        assert_eq!(analysis.downbeat_phase, 0);
    }
}

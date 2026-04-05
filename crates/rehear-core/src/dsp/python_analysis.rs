//! Python-backed rhythm analysis using stronger external MIR libraries.
//!
//! Backend order:
//! 1. Beat This! for beat + downbeat inference.
//! 2. BeatNet when available.
//! 3. Native Rust/aubio fallback in `analysis.rs`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use tracing::{debug, warn};

use crate::audio::decoder::decode_file;

use super::analysis::{
    RhythmAnalysis, RhythmBackend, TempoSection, analyze_rhythm, analyze_rhythm_with_bpm,
    detect_tempo_sections_with_ratio,
};

#[derive(Debug, Deserialize)]
struct PythonRhythmOutput {
    backend: RhythmBackend,
    bpm: f64,
    #[serde(default)]
    beat_times: Vec<f64>,
    #[serde(default)]
    downbeat_times: Vec<f64>,
    /// Tempo sections detected by the Python script (ruptures or binary segmentation).
    #[serde(default)]
    tempo_sections: Vec<PythonTempoSection>,
}

#[derive(Debug, Deserialize)]
struct PythonTempoSection {
    start_secs: f64,
    end_secs: f64,
    bpm: f64,
}

/// Check whether a Python module can be imported with the configured Python executable.
fn check_module(module: &str) -> bool {
    Command::new(python_executable())
        .args(["-c", &format!("import {module}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Returns the availability of the main Python beat analysis library.
/// madmom is not listed separately -- it is an internal enhancement used
/// automatically by Beat This! when present.
pub fn check_python_packages() -> Vec<(String, bool)> {
    vec![
        ("beat-this".to_string(), check_module("beat_this")),
    ]
}

/// Returns the path of the scripts subproject directory (contains pyproject.toml).
pub fn scripts_project_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("scripts")
}

/// Returns the Python inside the scripts subproject venv, if it has been synced.
fn scripts_venv_python() -> Option<PathBuf> {
    let p = scripts_project_dir().join(".venv").join("bin").join("python3");
    p.exists().then_some(p)
}

/// Returns the Python inside the uv-managed beat-this tool environment, if installed.
fn uv_tool_python() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let tools_base = PathBuf::from(&home).join(".local/share/uv/tools");
    for name in ["beat-this", "beat_this"] {
        let py = tools_base.join(name).join("bin/python3");
        if py.exists() {
            return Some(py);
        }
    }
    None
}

/// Returns the Python executable inside the dedicated rehear venv, if it exists.
fn rehear_venv_python() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let p = PathBuf::from(home)
        .join(".local/share/rehear/venv/bin/python3");
    p.exists().then_some(p)
}

/// The Python executable to use.
/// Priority: scripts venv > uv tool env > rehear venv > system python3.
fn python_executable() -> OsString {
    scripts_venv_python()
        .or_else(uv_tool_python)
        .or_else(rehear_venv_python)
        .map(|p| p.into_os_string())
        .unwrap_or_else(|| OsString::from("python3"))
}

pub fn is_python_rhythm_available() -> bool {
    Command::new(python_executable())
        .arg(script_path())
        .arg("--check")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub fn analyze_rhythm_file(path: &Path, beats_per_bar_hint: Option<u8>) -> Option<RhythmAnalysis> {
    analyze_rhythm_file_impl(path, None, None, beats_per_bar_hint)
        .or_else(|| native_from_file(path, beats_per_bar_hint))
}

pub fn analyze_rhythm_file_with_bpm(
    path: &Path,
    bpm: f64,
    beats_per_bar_hint: Option<u8>,
) -> Option<RhythmAnalysis> {
    analyze_rhythm_file_impl(path, Some(bpm), None, beats_per_bar_hint)
        .or_else(|| native_from_file_with_bpm(path, bpm, beats_per_bar_hint))
}

/// Analyze using a specific Python backend ("beat-this" or "beat-net").
/// Falls back to native if the Python backend fails or returns no result.
pub fn analyze_rhythm_file_with_forced_backend(
    path: &Path,
    backend: &str,
    beats_per_bar_hint: Option<u8>,
) -> Option<RhythmAnalysis> {
    analyze_rhythm_file_impl(path, None, Some(backend), beats_per_bar_hint)
        .or_else(|| native_from_file(path, beats_per_bar_hint))
}

fn analyze_rhythm_file_impl(
    path: &Path,
    forced_bpm: Option<f64>,
    forced_backend: Option<&str>,
    beats_per_bar_hint: Option<u8>,
) -> Option<RhythmAnalysis> {
    let output = run_python_analysis(path, forced_bpm, forced_backend)?;
    finalize_python_output(output, forced_bpm, beats_per_bar_hint)
}

fn run_python_analysis(
    path: &Path,
    forced_bpm: Option<f64>,
    forced_backend: Option<&str>,
) -> Option<PythonRhythmOutput> {
    let mut cmd = Command::new(python_executable());
    cmd.arg(script_path()).arg("--input").arg(path);
    if let Some(bpm) = forced_bpm {
        cmd.arg("--forced-bpm").arg(format!("{bpm:.6}"));
    }
    if let Some(backend) = forced_backend {
        match backend {
            // beat-this-nodbn: run beat-this but explicitly disable DBN (skip madmom).
            "beat-this-nodbn" => {
                cmd.arg("--backend").arg("beat-this-nodbn");
            }
            other => {
                cmd.arg("--backend").arg(other);
            }
        }
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        debug!(
            path = %path.display(),
            stderr = %String::from_utf8_lossy(&output.stderr),
            "python rhythm analysis failed"
        );
        return None;
    }
    serde_json::from_slice::<PythonRhythmOutput>(&output.stdout).ok()
}

fn finalize_python_output(
    output: PythonRhythmOutput,
    forced_bpm: Option<f64>,
    beats_per_bar_hint: Option<u8>,
) -> Option<RhythmAnalysis> {
    if output.beat_times.is_empty() {
        return None;
    }

    let bpm = forced_bpm.unwrap_or(output.bpm);
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }

    let beats_per_bar = derive_beats_per_bar(&output.beat_times, &output.downbeat_times)
        .or(beats_per_bar_hint)
        .unwrap_or(4)
        .clamp(1, 12);
    let downbeat_phase =
        derive_downbeat_phase(&output.beat_times, &output.downbeat_times, beats_per_bar);
    let beat_offset_secs = derive_beat_offset_secs(&output.beat_times, bpm)?;

    // Prefer sections detected by Python (ruptures / binary segmentation).
    // Fall back to the Rust implementation only when Python returned none.
    let tempo_sections: Vec<TempoSection> = {
        let raw: Vec<TempoSection> = if !output.tempo_sections.is_empty() {
            output
                .tempo_sections
                .into_iter()
                .filter(|s| s.bpm > 0.0 && s.end_secs > s.start_secs)
                .map(|s| TempoSection {
                    start_secs: s.start_secs,
                    end_secs: s.end_secs,
                    bpm: (s.bpm * 10.0).round() / 10.0,
                })
                .collect()
        } else {
            // Beat This! beat times are precise enough for a tighter threshold (1.25).
            let track_dur = output.beat_times.last().copied().unwrap_or(0.0);
            detect_tempo_sections_with_ratio(&output.beat_times, track_dur, 1.25)
        };
        // A x2 / ÷2 ratio is a half-speed / double-speed detection artifact.
        // Correct the half-time section to 2x and collapse to a single section.
        if raw.len() == 2 {
            let (bpm0, bpm1) = (raw[0].bpm, raw[1].bpm);
            let ratio = (bpm0 / bpm1).max(bpm1 / bpm0);
            if (ratio - 2.0).abs() < 0.30 {
                let corrected = if bpm0 > bpm1 { bpm0 } else { bpm1 };
                vec![TempoSection {
                    start_secs: raw[0].start_secs,
                    end_secs: raw[1].end_secs,
                    bpm: corrected,
                }]
            } else {
                raw
            }
        } else {
            raw
        }
    };

    Some(RhythmAnalysis {
        bpm: (bpm * 10.0).round() / 10.0,
        beat_offset_secs,
        beats_per_bar,
        downbeat_phase,
        beat_times: output.beat_times,
        downbeat_times: output.downbeat_times,
        backend: output.backend,
        tempo_sections,
    })
}

fn derive_beats_per_bar(beat_times: &[f64], downbeat_times: &[f64]) -> Option<u8> {
    let beat_indices = matched_downbeat_indices(beat_times, downbeat_times)?;
    let mut counts: Vec<usize> = beat_indices
        .windows(2)
        .map(|w| w[1].saturating_sub(w[0]))
        .filter(|count| (1..=12).contains(count))
        .collect();
    if counts.is_empty() {
        return None;
    }
    counts.sort_unstable();
    Some(counts[counts.len() / 2] as u8)
}

fn derive_downbeat_phase(beat_times: &[f64], downbeat_times: &[f64], beats_per_bar: u8) -> u8 {
    let beats_per_bar = beats_per_bar.max(1) as usize;
    let Some(indices) = matched_downbeat_indices(beat_times, downbeat_times) else {
        return 0;
    };
    let mut counts = vec![0usize; beats_per_bar];
    for idx in indices {
        counts[idx % beats_per_bar] += 1;
    }
    counts
        .iter()
        .enumerate()
        .max_by_key(|(_, count)| *count)
        .map(|(phase, _)| phase as u8)
        .unwrap_or(0)
}

fn matched_downbeat_indices(beat_times: &[f64], downbeat_times: &[f64]) -> Option<Vec<usize>> {
    if beat_times.is_empty() || downbeat_times.is_empty() {
        return None;
    }

    let beat_period = median_beat_period(beat_times)?;
    let tolerance = (beat_period * 0.35).max(0.04);
    let mut out = Vec::new();
    for &downbeat in downbeat_times {
        if let Some((idx, err)) = nearest_beat_index(beat_times, downbeat) {
            if err <= tolerance {
                out.push(idx);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    (!out.is_empty()).then_some(out)
}

fn nearest_beat_index(beat_times: &[f64], target: f64) -> Option<(usize, f64)> {
    beat_times
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| ((*a - target).abs()).total_cmp(&((*b - target).abs())))
        .map(|(idx, beat)| (idx, (*beat - target).abs()))
}

fn derive_beat_offset_secs(beat_times: &[f64], bpm: f64) -> Option<f64> {
    if beat_times.is_empty() || bpm <= 0.0 {
        return None;
    }
    let beat_period = 60.0 / bpm;
    let (sin_sum, cos_sum) = beat_times
        .iter()
        .fold((0.0, 0.0), |(sin_sum, cos_sum), beat| {
            let angle = beat.rem_euclid(beat_period) / beat_period * std::f64::consts::TAU;
            (sin_sum + angle.sin(), cos_sum + angle.cos())
        });
    let mut phase = sin_sum.atan2(cos_sum) / std::f64::consts::TAU * beat_period;
    if phase < 0.0 {
        phase += beat_period;
    }
    Some(phase)
}

fn median_beat_period(beat_times: &[f64]) -> Option<f64> {
    if beat_times.len() < 2 {
        return None;
    }
    let mut deltas: Vec<f64> = beat_times
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|dt| *dt > 0.2 && *dt < 1.5)
        .collect();
    if deltas.is_empty() {
        return None;
    }
    deltas.sort_by(|a, b| a.total_cmp(b));
    Some(deltas[deltas.len() / 2])
}

fn native_from_file(path: &Path, beats_per_bar_hint: Option<u8>) -> Option<RhythmAnalysis> {
    let decoded = decode_file(path).ok()?;
    warn!(path = %path.display(), "python rhythm backend unavailable, falling back to native analyzer");
    analyze_rhythm(
        decoded.waveform_samples.as_slice(),
        decoded.sample_rate,
        beats_per_bar_hint,
    )
}

fn native_from_file_with_bpm(
    path: &Path,
    bpm: f64,
    beats_per_bar_hint: Option<u8>,
) -> Option<RhythmAnalysis> {
    let decoded = decode_file(path).ok()?;
    warn!(
        path = %path.display(),
        bpm,
        "python rhythm backend unavailable, falling back to native analyzer"
    );
    analyze_rhythm_with_bpm(
        decoded.waveform_samples.as_slice(),
        decoded.sample_rate,
        bpm,
        beats_per_bar_hint,
    )
}

fn script_path() -> PathBuf {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));
    base.join("..")
        .join("..")
        .join("scripts")
        .join(OsString::from("rehear_analyze.py"))
}

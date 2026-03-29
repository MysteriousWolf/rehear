//! Stem separation via demucs (optional Python dependency).
//!
//! All public functions are either synchronous availability checks or async
//! subprocess wrappers. Callers are responsible for running them on an
//! appropriate executor (tokio via `iced::Task::perform`).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use thiserror::Error;
use tracing::{debug, info, warn};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// The four stems produced by demucs full separation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stem {
    Vocals = 0,
    Drums = 1,
    Bass = 2,
    Other = 3,
}

impl Stem {
    pub const ALL: [Stem; 4] = [Self::Vocals, Self::Drums, Self::Bass, Self::Other];

    pub fn label(self) -> &'static str {
        match self {
            Self::Vocals => "Vocals",
            Self::Drums => "Drums",
            Self::Bass => "Bass",
            Self::Other => "Other",
        }
    }

    fn file_name(self) -> &'static str {
        match self {
            Self::Vocals => "vocals.wav",
            Self::Drums => "drums.wav",
            Self::Bass => "bass.wav",
            Self::Other => "other.wav",
        }
    }
}

/// Paths to the four separated stem wav files produced by demucs.
#[derive(Debug, Clone)]
pub struct StemPaths {
    pub vocals: PathBuf,
    pub drums: PathBuf,
    pub bass: PathBuf,
    pub other: PathBuf,
}

impl StemPaths {
    pub fn for_stem(&self, stem: Stem) -> &Path {
        match stem {
            Stem::Vocals => &self.vocals,
            Stem::Drums => &self.drums,
            Stem::Bass => &self.bass,
            Stem::Other => &self.other,
        }
    }

    /// Return all four paths in [Vocals, Drums, Bass, Other] order.
    pub fn as_array(&self) -> [&Path; 4] {
        [&self.vocals, &self.drums, &self.bass, &self.other]
    }
}

#[derive(Debug, Error)]
pub enum StemError {
    #[error("demucs is not available (python3 -m demucs --help failed)")]
    NotAvailable,
    #[error("demucs process failed with exit code {0:?}")]
    ProcessFailed(Option<i32>),
    #[error("expected stem output not found: {0}")]
    OutputMissing(PathBuf),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

// ---------------------------------------------------------------------------
// Availability check (blocking, call once at startup)
// ---------------------------------------------------------------------------

/// Returns `true` if `python3 -m demucs --help` exits successfully.
pub fn is_demucs_available() -> bool {
    std::process::Command::new("python3")
        .args(["-m", "demucs", "--help"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Cache helpers
// ---------------------------------------------------------------------------

/// Directory where demucs writes stems:
/// `{output_base}/htdemucs/{track_file_stem}/`.
pub fn stem_dir(input: &Path, output_base: &Path) -> Option<PathBuf> {
    let name = input.file_stem()?.to_str()?;
    Some(output_base.join("htdemucs").join(name))
}

/// Return cached paths if all four wav files already exist (skip re-separation).
pub fn cached_stems(input: &Path, output_base: &Path) -> Option<StemPaths> {
    let dir = stem_dir(input, output_base)?;
    build_stem_paths(&dir).filter(|p| {
        p.vocals.exists() && p.drums.exists() && p.bass.exists() && p.other.exists()
    })
}

// ---------------------------------------------------------------------------
// Separation
// ---------------------------------------------------------------------------

/// Run demucs to separate `input` into four stems.
///
/// `output_base` is the parent directory; demucs creates
/// `{output_base}/htdemucs/{track_name}/{stem}.wav`.
///
/// `progress_tx` receives values in `[0.0, 1.0]` as demucs runs (parsed from
/// tqdm stderr output). The sender may be dropped without error.
///
/// Returns cached paths immediately without re-running demucs if all four
/// stems are already present.
pub async fn separate(
    input: PathBuf,
    output_base: PathBuf,
    progress_tx: tokio::sync::mpsc::UnboundedSender<f32>,
) -> Result<StemPaths, StemError> {
    // Return cached stems immediately.
    if let Some(cached) = cached_stems(&input, &output_base) {
        info!("stems already cached, skipping demucs");
        let _ = progress_tx.send(1.0);
        return Ok(cached);
    }

    std::fs::create_dir_all(&output_base)?;
    info!(
        input = %input.display(),
        output = %output_base.display(),
        "running demucs"
    );

    let mut child = tokio::process::Command::new("python3")
        .args([
            "-m",
            "demucs",
            "--out",
            output_base.to_str().unwrap_or("."),
            input.to_str().unwrap_or(""),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(StemError::Io)?;

    // Drain stderr on a background task, parsing tqdm progress percentages.
    if let Some(stderr) = child.stderr.take() {
        let tx = progress_tx.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                debug!(line = %line, "demucs stderr");
                if let Some(pct) = parse_progress_pct(&line) {
                    let _ = tx.send(pct);
                }
            }
        });
    }

    let status = child.wait().await?;
    if !status.success() {
        return Err(StemError::ProcessFailed(status.code()));
    }

    // Find stem paths: try the expected name first, then walk the htdemucs dir.
    let paths = cached_stems(&input, &output_base)
        .or_else(|| find_stem_outputs(&output_base))
        .ok_or_else(|| {
            StemError::OutputMissing(
                output_base
                    .join("htdemucs")
                    .join("?")
                    .join(Stem::Vocals.file_name()),
            )
        })?;

    for p in paths.as_array() {
        if !p.exists() {
            return Err(StemError::OutputMissing(p.to_path_buf()));
        }
    }

    let _ = progress_tx.send(1.0);
    info!("demucs separation complete");
    Ok(paths)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Parse a progress percentage from a tqdm-style line like "  42%|...".
fn parse_progress_pct(line: &str) -> Option<f32> {
    let trimmed = line.trim_start();
    let pct_pos = trimmed.find('%')?;
    let num_str = trimmed[..pct_pos].trim();
    num_str
        .parse::<f32>()
        .ok()
        .map(|n| (n / 100.0).clamp(0.0, 1.0))
}

fn build_stem_paths(dir: &Path) -> Option<StemPaths> {
    Some(StemPaths {
        vocals: dir.join(Stem::Vocals.file_name()),
        drums: dir.join(Stem::Drums.file_name()),
        bass: dir.join(Stem::Bass.file_name()),
        other: dir.join(Stem::Other.file_name()),
    })
}

/// Walk `{output_base}/htdemucs/` to find the first subdirectory that
/// contains all four stem wav files. Fallback for when track names contain
/// non-ASCII or special characters that demucs sanitises differently.
fn find_stem_outputs(output_base: &Path) -> Option<StemPaths> {
    let model_dir = output_base.join("htdemucs");
    for entry in std::fs::read_dir(&model_dir).ok()?.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        if let Some(paths) = build_stem_paths(&dir) {
            if paths.vocals.exists()
                && paths.drums.exists()
                && paths.bass.exists()
                && paths.other.exists()
            {
                warn!(dir = %dir.display(), "found stems in non-standard directory");
                return Some(paths);
            }
        }
    }
    None
}

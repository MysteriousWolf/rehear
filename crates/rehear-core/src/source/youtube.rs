//! yt-dlp subprocess integration for YouTube search and audio download.

use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;
use tokio::process::Command;
use tracing::{debug, info, warn};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum YtDlpError {
    #[error(
        "yt-dlp not found -- install it with `brew install yt-dlp` or `pip install yt-dlp`"
    )]
    NotFound,
    #[error("yt-dlp exited with code {0}:\n{1}")]
    ProcessFailed(i32, String),
    #[error("failed to parse yt-dlp output: {0}")]
    ParseError(#[from] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    /// YouTube video ID (e.g. "dQw4w9WgXcQ").
    pub id: String,
    pub title: String,
    pub channel: String,
    /// Duration in seconds, None for live streams or unknown.
    pub duration_secs: Option<f64>,
    pub thumbnail_url: Option<String>,
}

impl SearchResult {
    /// Format duration as `M:SS` or `--:--` if unknown.
    pub fn fmt_duration(&self) -> String {
        match self.duration_secs {
            None => "--:--".into(),
            Some(s) => {
                let s = s as u64;
                format!("{}:{:02}", s / 60, s % 60)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal deserialization struct (matches yt-dlp's JSON schema)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct VideoInfo {
    id: String,
    title: String,
    channel: Option<String>,
    uploader: Option<String>, // fallback when channel is absent
    duration: Option<f64>,
    thumbnail: Option<String>,
}

impl VideoInfo {
    fn into_search_result(self) -> SearchResult {
        SearchResult {
            id: self.id,
            title: self.title,
            channel: self.channel.or(self.uploader).unwrap_or_default(),
            duration_secs: self.duration,
            thumbnail_url: self.thumbnail,
        }
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Search YouTube and return up to 5 results.
///
/// Runs: `yt-dlp --dump-json --quiet --no-playlist "ytsearch5:{query}"`
pub async fn search(query: &str) -> Result<Vec<SearchResult>, YtDlpError> {
    let ytdlp = find_ytdlp()?;
    let search_arg = format!("ytsearch5:{query}");

    info!(%query, "running yt-dlp search");
    debug!(cmd = format!("{ytdlp} --dump-json --quiet --no-playlist {search_arg:?}"));

    let output = Command::new(ytdlp)
        .args(["--dump-json", "--quiet", "--no-playlist", &search_arg])
        .output()
        .await
        .map_err(|e| io_or_not_found(e))?;

    info!(status = %output.status, "yt-dlp search finished");

    if !output.status.success() {
        let stderr = lossy_trimmed(&output.stderr);
        return Err(YtDlpError::ProcessFailed(
            output.status.code().unwrap_or(-1),
            stderr,
        ));
    }

    // yt-dlp emits one JSON object per line.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let results: Vec<SearchResult> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let info: VideoInfo = serde_json::from_str(line)?;
            Ok(info.into_search_result())
        })
        .collect::<Result<_, serde_json::Error>>()?;

    info!(count = results.len(), "search results received");
    Ok(results)
}

/// Download a YouTube video as WAV audio to `output_dir/{video_id}.wav`.
///
/// Skips the download if the file already exists (cache hit).
/// Runs: `yt-dlp -x --audio-format wav -o "{output_dir}/%(id)s.%(ext)s" <url>`
pub async fn download(video_id: &str, output_dir: &Path) -> Result<PathBuf, YtDlpError> {
    let ytdlp = find_ytdlp()?;

    // Cache hit: yt-dlp writes {id}.wav after converting.
    let cached = output_dir.join(format!("{video_id}.wav"));
    if cached.exists() {
        info!(path = %cached.display(), "cache hit -- skipping download");
        return Ok(cached);
    }

    tokio::fs::create_dir_all(output_dir).await?;

    let url = format!("https://www.youtube.com/watch?v={video_id}");
    let tmpl = output_dir
        .join("%(id)s.%(ext)s")
        .to_string_lossy()
        .into_owned();

    info!(%video_id, %url, "starting yt-dlp download");
    debug!(
        cmd = format!(
            "{ytdlp} -x --audio-format wav --audio-quality 0 --no-playlist -o {tmpl:?} {url}"
        )
    );

    let output = Command::new(ytdlp)
        .args([
            "-x",
            "--audio-format",
            "wav",
            "--audio-quality",
            "0",
            "--no-playlist",
            "-o",
            &tmpl,
            &url,
        ])
        .output()
        .await
        .map_err(|e| io_or_not_found(e))?;

    info!(status = %output.status, "yt-dlp download finished");

    if !output.status.success() {
        let stderr = lossy_trimmed(&output.stderr);
        warn!(%stderr, "yt-dlp download failed");
        return Err(YtDlpError::ProcessFailed(
            output.status.code().unwrap_or(-1),
            stderr,
        ));
    }

    // Return expected path if conversion succeeded.
    if cached.exists() {
        return Ok(cached);
    }

    // Fallback: find any file with this video_id prefix (e.g. if ext differs).
    find_by_prefix(output_dir, video_id).ok_or_else(|| {
        YtDlpError::ProcessFailed(
            0,
            format!("output file not found after download of {video_id}"),
        )
    })
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Locate the yt-dlp binary by probing PATH and common install locations.
/// Uses a blocking version check -- fast enough to call from async context.
fn find_ytdlp() -> Result<&'static str, YtDlpError> {
    const CANDIDATES: &[&str] = &[
        "yt-dlp",
        "/opt/homebrew/bin/yt-dlp",
        "/usr/local/bin/yt-dlp",
        "/usr/bin/yt-dlp",
    ];
    for &path in CANDIDATES {
        let result = std::process::Command::new(path)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match result {
            Ok(s) if s.success() => {
                debug!(path, "yt-dlp found");
                return Ok(path);
            }
            Ok(_) | Err(_) => {} // not at this path, try next
        }
    }
    Err(YtDlpError::NotFound)
}

fn io_or_not_found(e: io::Error) -> YtDlpError {
    if e.kind() == io::ErrorKind::NotFound {
        YtDlpError::NotFound
    } else {
        YtDlpError::Io(e)
    }
}

fn lossy_trimmed(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

fn find_by_prefix(dir: &Path, prefix: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find_map(|e| {
            let name = e.file_name();
            name.to_str()?
                .starts_with(prefix)
                .then(|| e.path())
        })
}

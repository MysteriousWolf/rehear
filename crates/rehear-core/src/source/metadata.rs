//! Track metadata: embedded tags, MusicBrainz/Cover Art Archive lookup,
//! and YouTube thumbnail fallback.

use std::path::Path;

use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::prelude::*;
use lofty::probe::Probe;
use serde::Deserialize;
use tracing::{debug, warn};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct TrackMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Raw JPEG or PNG bytes, ready to display.
    pub cover_art: Option<Vec<u8>>,
    pub bpm: Option<f64>,
}

// ---------------------------------------------------------------------------
// Local file metadata (lofty)
// ---------------------------------------------------------------------------

/// Read tags from any audio file supported by lofty.
/// Returns a `TrackMetadata` with whatever fields were found; all fields are
/// optional so a parse failure still returns a usable (empty) struct.
pub fn read_local_metadata(path: &Path) -> TrackMetadata {
    let mut meta = TrackMetadata::default();

    let tagged = match Probe::open(path)
        .and_then(|p| p.options(ParseOptions::new()).read())
    {
        Ok(f) => f,
        Err(e) => {
            warn!(err = %e, path = %path.display(), "lofty: failed to read tags");
            return meta;
        }
    };

    let tag = match tagged.primary_tag().or_else(|| tagged.first_tag()) {
        Some(t) => t,
        None => {
            debug!(path = %path.display(), "no tags found");
            return meta;
        }
    };

    meta.title = tag.title().map(|s| s.to_string());
    meta.artist = tag.artist().map(|s| s.to_string());
    meta.album = tag.album().map(|s| s.to_string());

    // BPM -- stored as a text frame in ID3/Vorbis.
    if let Some(bpm_str) = tag.get_string(&lofty::tag::ItemKey::Bpm) {
        if let Ok(b) = bpm_str.parse::<f64>() {
            meta.bpm = Some(b);
        }
    }

    // Embedded cover art.
    for pic in tag.pictures() {
        use lofty::picture::PictureType;
        if matches!(
            pic.pic_type(),
            PictureType::CoverFront | PictureType::Other | PictureType::Undefined(_)
        ) {
            meta.cover_art = Some(pic.data().to_vec());
            break;
        }
    }

    debug!(
        title = ?meta.title,
        artist = ?meta.artist,
        album = ?meta.album,
        has_art = meta.cover_art.is_some(),
        "local metadata read"
    );

    meta
}

// ---------------------------------------------------------------------------
// MusicBrainz + Cover Art Archive
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct MbRecording {
    releases: Option<Vec<MbRelease>>,
}

#[derive(Debug, Deserialize)]
struct MbRelease {
    id: String,
}

#[derive(Debug, Deserialize)]
struct MbSearchResult {
    recordings: Vec<MbRecording>,
}

/// Fetch cover art bytes from the Cover Art Archive for a given MusicBrainz
/// release ID. Returns `None` if the release has no art or the request fails.
async fn fetch_caa_art(release_id: &str, client: &reqwest::Client) -> Option<Vec<u8>> {
    let url = format!(
        "https://coverartarchive.org/release/{}/front",
        release_id
    );
    debug!(%url, "fetching cover art");
    let resp = client
        .get(&url)
        .header("User-Agent", "rehear/0.1 (https://github.com/rehear)")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.bytes().await.ok().map(|b| b.to_vec())
}

/// Search MusicBrainz for a recording and return the first release ID found.
async fn search_musicbrainz(
    artist: &str,
    title: &str,
    client: &reqwest::Client,
) -> Option<String> {
    let query = format!("recording:\"{}\" AND artist:\"{}\"", title, artist);
    let url = "https://musicbrainz.org/ws/2/recording";
    debug!(%query, "MusicBrainz search");

    let resp = client
        .get(url)
        .query(&[("query", query.as_str()), ("fmt", "json"), ("limit", "1")])
        .header("User-Agent", "rehear/0.1 (https://github.com/rehear)")
        .send()
        .await
        .ok()?;

    if !resp.status().is_success() {
        return None;
    }

    let result: MbSearchResult = resp.json().await.ok()?;
    result
        .recordings
        .into_iter()
        .next()?
        .releases?
        .into_iter()
        .next()
        .map(|r| r.id)
}

/// Fetch cover art via MusicBrainz search -> Cover Art Archive.
/// Returns `None` if no art is found or either request fails.
pub async fn fetch_musicbrainz_art(artist: &str, title: &str) -> Option<Vec<u8>> {
    let client = reqwest::Client::new();
    let release_id = search_musicbrainz(artist, title, &client).await?;
    fetch_caa_art(&release_id, &client).await
}

// ---------------------------------------------------------------------------
// YouTube thumbnail
// ---------------------------------------------------------------------------

/// Download the thumbnail for a YouTube video ID.
/// Uses the standard `maxresdefault` then `hqdefault` fallback URLs.
pub async fn fetch_youtube_thumbnail(video_id: &str) -> Option<Vec<u8>> {
    let client = reqwest::Client::new();
    for quality in &["maxresdefault", "hqdefault"] {
        let url = format!(
            "https://i.ytimg.com/vi/{}/{}.jpg",
            video_id, quality
        );
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    debug!(video_id, quality, "YouTube thumbnail fetched");
                    return Some(bytes.to_vec());
                }
            }
        }
    }
    None
}

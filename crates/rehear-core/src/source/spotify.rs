//! Spotify Web API client for track metadata enrichment.
//!
//! Uses the Client Credentials flow -- no user login required.
//! Credentials are provided by the caller (loaded from config or env vars by
//! the application layer).  All functions are async and can be used with
//! `tokio::task::spawn` or `iced::Task::perform`.

use reqwest::Client;
use serde::Deserialize;
use thiserror::Error;
use tracing::{debug, warn};

use crate::music::{Key, MusicalKey, Scale};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Spotify API credentials (Client Credentials flow, no user auth).
#[derive(Debug, Clone)]
pub struct SpotifyCredentials {
    pub client_id: String,
    pub client_secret: String,
}

/// Enriched track info returned after a successful Spotify lookup.
#[derive(Debug, Clone)]
pub struct SpotifyTrackInfo {
    /// Spotify track ID.
    pub track_id: String,
    pub title: String,
    /// Comma-joined artist names.
    pub artist: String,
    pub album: Option<String>,
    /// Tempo in BPM from audio features (None if Spotify did not detect it).
    pub bpm: Option<f64>,
    /// Musical key derived from Spotify pitch class + mode.
    pub key: Option<MusicalKey>,
    /// Beats per bar.
    pub time_signature: Option<u8>,
    /// Energy in [0.0, 1.0].
    pub energy: Option<f32>,
}

#[derive(Debug, Error)]
pub enum SpotifyError {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Spotify API returned {status}: {body}")]
    Api { status: u16, body: String },
}

// ---------------------------------------------------------------------------
// Internal serde shapes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
}

#[derive(Deserialize)]
struct SearchResponse {
    tracks: TracksPage,
}

#[derive(Deserialize)]
struct TracksPage {
    items: Vec<TrackItem>,
}

#[derive(Deserialize)]
struct TrackItem {
    id: String,
    name: String,
    artists: Vec<ArtistItem>,
    album: AlbumItem,
}

#[derive(Deserialize)]
struct ArtistItem {
    name: String,
}

#[derive(Deserialize)]
struct AlbumItem {
    name: String,
}

/// Subset of the Spotify audio-features object that rehear cares about.
#[derive(Deserialize)]
struct AudioFeatures {
    /// Pitch Class notation: 0=C, 1=C#, ..., 11=B.  -1 = undetected.
    key: i32,
    /// 1 = major, 0 = minor.
    mode: i32,
    tempo: f64,
    time_signature: i32,
    energy: f32,
}

// ---------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------

/// Obtain an access token using the Client Credentials flow.
async fn get_token(client: &Client, creds: &SpotifyCredentials) -> Result<String, SpotifyError> {
    let resp = client
        .post("https://accounts.spotify.com/api/token")
        .basic_auth(&creds.client_id, Some(&creds.client_secret))
        .form(&[("grant_type", "client_credentials")])
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(SpotifyError::Api { status, body });
    }

    let t: TokenResponse = resp.json().await?;
    debug!("spotify: token acquired");
    Ok(t.access_token)
}

/// Return the top search hit for `query`, or `None` if results are empty.
async fn search_track(
    client: &Client,
    token: &str,
    query: &str,
) -> Result<Option<TrackItem>, SpotifyError> {
    let resp = client
        .get("https://api.spotify.com/v1/search")
        .bearer_auth(token)
        .query(&[("q", query), ("type", "track"), ("limit", "1")])
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(SpotifyError::Api { status, body });
    }

    let data: SearchResponse = resp.json().await?;
    Ok(data.tracks.items.into_iter().next())
}

/// Fetch audio features for a given Spotify track ID.
async fn get_audio_features(
    client: &Client,
    token: &str,
    track_id: &str,
) -> Result<AudioFeatures, SpotifyError> {
    let url = format!("https://api.spotify.com/v1/audio-features/{track_id}");
    let resp = client.get(&url).bearer_auth(token).send().await?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(SpotifyError::Api { status, body });
    }

    Ok(resp.json().await?)
}

/// Convert Spotify pitch class (0-11) and mode (0=minor, 1=major) to `MusicalKey`.
/// Returns `None` for pitch class -1 (undetected).
fn spotify_key(pitch_class: i32, mode: i32) -> Option<MusicalKey> {
    let root = match pitch_class {
        0 => Key::C,
        1 => Key::Cs,
        2 => Key::D,
        3 => Key::Ds,
        4 => Key::E,
        5 => Key::F,
        6 => Key::Fs,
        7 => Key::G,
        8 => Key::Gs,
        9 => Key::A,
        10 => Key::As,
        11 => Key::B,
        _ => return None,
    };
    let scale = if mode == 1 {
        Scale::Major
    } else {
        Scale::Minor
    };
    Some(MusicalKey::new(root, scale))
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Search Spotify for a track matching `artist` + `title` and return enriched
/// metadata including key and tempo from audio features.
///
/// Returns:
/// - `Ok(Some(info))` on success with a match.
/// - `Ok(None)` if no matching track was found.
/// - `Err(e)` on network or API errors (caller should log and continue).
pub async fn enrich_track(
    creds: &SpotifyCredentials,
    artist: Option<&str>,
    title: &str,
) -> Result<Option<SpotifyTrackInfo>, SpotifyError> {
    let client = Client::new();
    let token = get_token(&client, creds).await?;

    let query = match artist {
        Some(a) => format!("{a} {title}"),
        None => title.to_string(),
    };
    debug!(%query, "spotify: searching");

    let Some(track) = search_track(&client, &token, &query).await? else {
        debug!("spotify: no results");
        return Ok(None);
    };

    debug!(id = %track.id, name = %track.name, "spotify: track found");

    let features = match get_audio_features(&client, &token, &track.id).await {
        Ok(f) => Some(f),
        Err(e) => {
            warn!(err = %e, "spotify: audio features unavailable, using track info only");
            None
        }
    };

    let (bpm, key, time_signature, energy) = match features {
        Some(f) => (
            Some(f.tempo).filter(|&t| t > 0.0),
            spotify_key(f.key, f.mode),
            Some(f.time_signature as u8).filter(|&t| t > 0),
            Some(f.energy),
        ),
        None => (None, None, None, None),
    };

    let artist_str = track
        .artists
        .into_iter()
        .map(|a| a.name)
        .collect::<Vec<_>>()
        .join(", ");

    Ok(Some(SpotifyTrackInfo {
        track_id: track.id,
        title: track.name,
        artist: artist_str,
        album: Some(track.album.name).filter(|s| !s.is_empty()),
        bpm,
        key,
        time_signature,
        energy,
    }))
}

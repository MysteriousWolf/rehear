//! Application configuration loaded from ~/.config/rehear/config.toml
//! or environment variables.
//!
//! The file is optional -- all fields default to absent.  Missing or
//! unreadable config is silently ignored; features that require credentials
//! simply stay disabled.
//!
//! User preferences (mutable at runtime) are stored separately in
//! ~/.config/rehear/settings.toml.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use rehear_core::SpotifyCredentials;

// ---------------------------------------------------------------------------
// Config file schema
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct AppConfig {
    #[serde(default)]
    spotify: SpotifySection,
}

#[derive(Debug, Deserialize, Default)]
struct SpotifySection {
    client_id: Option<String>,
    client_secret: Option<String>,
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Settings (user preferences, written at runtime)
// ---------------------------------------------------------------------------

/// User preferences persisted to `$XDG_CONFIG_HOME/rehear/settings.toml`.
#[derive(Debug, Serialize, Deserialize, Default)]
pub struct AppSettings {
    #[serde(default)]
    pub analysis: AnalysisSettings,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct AnalysisSettings {
    /// Preferred BPM detection backend.
    /// Valid values: "beat-this", "beat-this-nodbn", "native".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_backend: Option<String>,
}

/// Return the path to the settings file: `$XDG_CONFIG_HOME/rehear/settings.toml`.
fn settings_file_path() -> Option<PathBuf> {
    let dir = config_dir()?;
    Some(dir.join("settings.toml"))
}

/// Load user preferences; returns defaults on any error.
pub fn load_settings() -> AppSettings {
    let path = match settings_file_path() {
        Some(p) => p,
        None => return AppSettings::default(),
    };
    let contents = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => return AppSettings::default(),
    };
    toml::from_str(&contents).unwrap_or_default()
}

/// Persist user preferences; silently ignores errors.
pub fn save_settings(settings: &AppSettings) {
    let Some(path) = settings_file_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(contents) = toml::to_string_pretty(settings) {
        let _ = std::fs::write(path, contents);
    }
}

// ---------------------------------------------------------------------------
// Config file (credentials, read-only)
// ---------------------------------------------------------------------------

/// Return the rehear config directory.
fn config_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("rehear"));
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()?;
    Some(PathBuf::from(home).join(".config").join("rehear"))
}

/// Return the path to the config file: `$XDG_CONFIG_HOME/rehear/config.toml`
/// falling back to `~/.config/rehear/config.toml`.
pub fn config_file_path() -> Option<PathBuf> {
    Some(config_dir()?.join("config.toml"))
}

/// Load Spotify credentials, trying in order:
/// 1. Environment variables `SPOTIFY_CLIENT_ID` and `SPOTIFY_CLIENT_SECRET`.
/// 2. `[spotify]` section in the config file.
///
/// Returns `None` if no credentials are found -- Spotify integration is
/// silently skipped in that case.
pub fn load_spotify_credentials() -> Option<SpotifyCredentials> {
    // Env vars take precedence so developers can override without touching the file.
    let env_id = std::env::var("SPOTIFY_CLIENT_ID")
        .ok()
        .filter(|s| !s.is_empty());
    let env_secret = std::env::var("SPOTIFY_CLIENT_SECRET")
        .ok()
        .filter(|s| !s.is_empty());
    if let (Some(client_id), Some(client_secret)) = (env_id, env_secret) {
        return Some(SpotifyCredentials {
            client_id,
            client_secret,
        });
    }

    // Fall back to config file.
    let path = config_file_path()?;
    let contents = std::fs::read_to_string(&path).ok()?;
    let config: AppConfig = toml::from_str(&contents).ok()?;

    let id = config.spotify.client_id.filter(|s| !s.is_empty())?;
    let secret = config.spotify.client_secret.filter(|s| !s.is_empty())?;
    Some(SpotifyCredentials {
        client_id: id,
        client_secret: secret,
    })
}

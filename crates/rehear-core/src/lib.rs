pub mod audio;
pub mod dsp;
pub mod engine;
pub mod music;
pub mod source;
pub mod transport;

pub use engine::Engine;
pub use music::{semitone_distance, Key, MusicalKey, Scale, ALL_KEYS, ALL_SCALES};
pub use dsp::analysis::analyze_bpm_from_path;
pub use dsp::export::{
    export_track, CountInConfig as ExportCountInConfig, ExportConfig, ExportError,
    StemMixConfig as ExportStemMixConfig,
};
pub use dsp::stems::{
    cached_stems, is_demucs_available, separate as separate_stems, Stem, StemError, StemPaths,
};
pub use source::metadata::{
    fetch_musicbrainz_art, fetch_youtube_thumbnail, read_local_metadata, TrackMetadata,
};
pub use source::youtube::{SearchResult, YtDlpError};
pub use transport::{EngineCommand, LoadedPayload, LoopRegion, PlaybackState, TransportStatus};

#[cfg(feature = "spotify")]
pub use source::spotify::{enrich_track, SpotifyCredentials, SpotifyError, SpotifyTrackInfo};

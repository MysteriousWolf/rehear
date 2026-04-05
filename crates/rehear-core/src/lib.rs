pub mod audio;
pub mod dsp;
pub mod engine;
pub mod music;
pub mod source;
pub mod transport;

pub use dsp::analysis::{
    RhythmAnalysis, RhythmBackend, TempoSection, analyze_rhythm, analyze_rhythm_with_bpm,
    detect_bpm, detect_tempo_sections, detect_tempo_sections_with_ratio, normalize_beat_events,
};
pub use dsp::export::{
    CountInConfig as ExportCountInConfig, ExportConfig, ExportError,
    StemMixConfig as ExportStemMixConfig, export_track,
};
pub use dsp::python_analysis::{
    analyze_rhythm_file, analyze_rhythm_file_with_bpm, analyze_rhythm_file_with_forced_backend,
    check_python_packages, is_python_rhythm_available, scripts_project_dir,
};
pub use dsp::stems::{
    Stem, StemError, StemPaths, cached_stems, is_demucs_available, separate as separate_stems,
};
pub use engine::Engine;
pub use music::{ALL_KEYS, ALL_SCALES, Key, MusicalKey, Scale, semitone_distance};
pub use source::colors::{AccentColors, extract_accent_colors};
pub use source::metadata::{
    TrackMetadata, fetch_musicbrainz_art, fetch_youtube_thumbnail, read_local_metadata,
};
pub use source::youtube::{SearchResult, YtDlpError};
pub use transport::{EngineCommand, LoadedPayload, LoopRegion, PlaybackState, TransportStatus};

#[cfg(feature = "spotify")]
pub use source::spotify::{SpotifyCredentials, SpotifyError, SpotifyTrackInfo, enrich_track};

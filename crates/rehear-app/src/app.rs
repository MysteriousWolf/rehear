use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use iced::keyboard::key::Named;
use iced::keyboard::{self, Key as KbKey, Modifiers};
use iced::widget::{
    button, checkbox, column, container, opaque, pick_list, radio, responsive, row, scrollable,
    slider, svg, text, text_input,
};
use iced::{Color, Element, Font, Length, Size, Subscription, Task};

use crate::{
    config::{load_settings, save_settings, AnalysisSettings, AppSettings},
    icons, theme,
};
use rehear_core::{
    ALL_KEYS, ALL_SCALES, AccentColors, Engine, EngineCommand, ExportConfig, ExportCountInConfig,
    ExportStemMixConfig, Key, LoopRegion, MusicalKey, PlaybackState, RhythmAnalysis, RhythmBackend,
    Scale, SearchResult, SpotifyCredentials, SpotifyTrackInfo, Stem, StemPaths, TempoSection,
    TrackMetadata, TransportStatus, analyze_rhythm, analyze_rhythm_file,
    analyze_rhythm_file_with_bpm, analyze_rhythm_file_with_forced_backend,
    analyze_rhythm_with_bpm, cached_stems, enrich_track, normalize_beat_events,
    export_track, extract_accent_colors, fetch_musicbrainz_art, fetch_youtube_thumbnail,
    check_python_packages, is_demucs_available, is_python_rhythm_available, read_local_metadata,
    scripts_project_dir, semitone_distance,
    separate_stems, source::youtube,
};
use tracing::{debug, info};

use crate::widgets::waveform;

const CONTROL_PANEL_BREAKPOINT: f32 = 900.0;
const SEARCH_HEIGHT: f32 = 40.0;
const MIN_NOW_PLAYING_HEIGHT: f32 = 88.0;
const MAX_NOW_PLAYING_HEIGHT: f32 = 120.0;
const MIN_TRANSPORT_HEIGHT: f32 = 42.0;
const MAX_TRANSPORT_HEIGHT: f32 = 50.0;
const MIN_CONTROLS_HEIGHT: f32 = 116.0;
const MAX_CONTROLS_HEIGHT: f32 = 140.0;
const ACCENT_TRANSITION_DURATION: Duration = Duration::from_millis(300);

// ---------------------------------------------------------------------------
// Analysis backend selection
// ---------------------------------------------------------------------------

/// The BPM detection backend the user has selected.
/// Stored as a string in settings.toml; this enum is the in-memory form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalysisBackend {
    /// Beat This! Python library (uses madmom for DBN automatically when installed).
    BeatThis,
    /// Pure Rust native fallback.
    Native,
}

impl AnalysisBackend {
    pub fn from_settings_str(s: &str) -> Self {
        match s {
            "beat-this" => Self::BeatThis,
            "native" => Self::Native,
            _ => Self::BeatThis,
        }
    }

    pub fn to_settings_str(self) -> &'static str {
        match self {
            Self::BeatThis => "beat-this",
            Self::Native => "native",
        }
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

pub struct Rehear {
    engine: Engine,
    track_name: Option<String>,
    /// Path of the most recently loaded file -- used for BPM analysis.
    current_path: Option<PathBuf>,
    loading: bool,
    last_seek: Option<Instant>,

    // Search
    search_query: String,
    search_results: Vec<SearchResult>,
    searching: bool,
    search_error: Option<String>,
    /// Video ID currently being downloaded, if any.
    downloading: Option<String>,
    download_error: Option<String>,
    cache_dir: PathBuf,

    // Pitch
    source_key: Option<MusicalKey>,
    target_key: Option<MusicalKey>,
    /// Manual semitone shift in [-12, 12]. Auto-filled from key pair when both are set.
    semitone_shift: i32,
    /// Playback speed multiplier. Updated by slider, BPM ratio, and tap tempo.
    tempo_ratio: f64,

    // BPM
    /// BPM detected by analysis or manually set via tap tempo.
    detected_bpm: Option<f64>,
    detecting_bpm: bool,
    rhythm_backend: Option<RhythmBackend>,
    /// User's desired playback BPM (derived from target_bpm_str).
    target_bpm: Option<f64>,
    /// Raw text in the target BPM input box.
    target_bpm_str: String,
    /// Timestamps of recent Tap Tempo button presses.
    tap_times: Vec<Instant>,

    // Loop
    loop_enabled: bool,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    loop_delay_ms: u32,

    // Count-in
    count_in_enabled: bool,
    count_in_on_loop: bool,
    count_in_bars: u8,
    metronome_enabled: bool,

    /// Normalized playback position in [0.0, 1.0].
    playback_pos: f64,
    transport: Option<TransportStatus>,

    // UI state
    show_help: bool,

    // Waveform
    /// Peak data received once when a track loads; None until a track is loaded.
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    /// Mono audio samples used for high-detail waveform rendering.
    waveform_samples: Option<Arc<Vec<f32>>>,
    waveform_sample_rate: u32,
    /// Time under the hover cursor; displayed below the waveform.
    waveform_hover: Option<Duration>,
    /// Shared hover position in track-normalized [0,1].
    waveform_hover_norm: Option<f64>,
    /// Zoom factor for the detail waveform (1.0 = full song visible).
    waveform_zoom: f64,
    /// Normalised start offset of the detail view window [0.0, 1.0).
    waveform_offset: f64,
    /// Detected beat origin in source-track seconds.
    beat_grid_offset_secs: f64,
    /// Beats per bar used to distinguish beat lines from bar lines.
    beats_per_bar: u8,
    /// Beat phase treated as the downbeat.
    downbeat_phase: u8,
    /// Explicit beat locations from the rhythm backend, in source-track seconds.
    beat_times: Arc<Vec<f64>>,
    /// Explicit downbeat locations from the rhythm backend, in source-track seconds.
    downbeat_times: Arc<Vec<f64>>,
    /// Passages with significantly different tempos (empty when tempo is constant).
    tempo_sections: Arc<Vec<TempoSection>>,
    /// Index of the tempo section currently under the playback position.
    /// Updated in StatusTick; used to trigger ratio updates at section boundaries.
    current_section_idx: Option<usize>,
    /// True while the user is dragging to scrub.
    scrubbing: bool,
    /// Transport state before scrub started -- used to decide whether to resume.
    was_playing_before_scrub: bool,

    // Metadata / album art
    track_metadata: Option<TrackMetadata>,
    accent_colors: Option<AccentColors>,
    accent_palette: theme::AccentPalette,
    accent_transition: Option<AccentTransition>,
    /// Decoded cover art ready for display; None until loaded.
    cover_art: Option<iced::widget::image::Handle>,
    cover_art_loading: bool,
    /// YouTube video ID of the currently loaded track, if any.
    youtube_video_id: Option<String>,
    /// Monotonic generation for async track-bound work.
    track_load_id: u64,

    // Spotify enrichment
    /// Cached credentials (loaded once at startup; None = Spotify disabled).
    spotify_creds: Option<SpotifyCredentials>,
    /// True while an enrichment request is in flight.
    spotify_loading: bool,
    /// True when source_key was populated by Spotify data.
    source_key_from_spotify: bool,
    /// True when detected_bpm was populated by Spotify data.
    bpm_from_spotify: bool,

    // Stem separation (demucs)
    /// Whether `python3 -m demucs` is available on this system.
    demucs_available: bool,
    /// Whether the Python rhythm-analysis worker is available on this system.
    python_rhythm_available: bool,
    /// True while beat-this / ruptures are being installed.
    python_deps_installing: bool,
    /// Show the install modal (pre-install, installing, or post-install phases).
    show_python_install_modal: bool,
    /// Pre-install package status: (name, is_already_installed).
    python_package_status: Vec<(String, bool)>,
    /// Whether to include madmom (optional DBN post-processor) in the install.
    install_madmom: bool,
    /// True when the "re-run detection" backend picker modal is open.
    show_redetect_modal: bool,
    /// Package availability snapshot taken when the re-detect modal is opened.
    redetect_package_cache: Vec<(String, bool)>,
    /// User's preferred BPM detection backend; persisted to settings.toml.
    preferred_backend: AnalysisBackend,
    /// Live log lines written by the install task; polled in StatusTick.
    python_install_log: Arc<Mutex<Vec<String>>>,
    /// Snapshot of the install log for rendering (updated in StatusTick).
    python_install_log_snapshot: Vec<String>,
    /// None = not run, Some(true) = success, Some(false) = failed.
    python_install_result: Option<bool>,
    /// True while a demucs separation subprocess is running.
    separating: bool,
    /// Progress in [0.0, 1.0]; updated from a shared atomic polled in StatusTick.
    separation_progress: f32,
    /// Shared atomic written by the separation task, read by StatusTick.
    separation_progress_atomic: Option<Arc<AtomicU32>>,
    /// Paths to the separated stem wav files once demucs finishes.
    stems_paths: Option<StemPaths>,
    /// Mirrors engine stems_active from TransportStatus.
    stems_active: bool,
    /// Per-stem volume [0.0, 1.0]. Order: Vocals, Drums, Bass, Other.
    stem_volumes: [f32; 4],
    /// Per-stem mute flags.
    stem_muted: [bool; 4],
    /// When Some(i), only stem i is playing (solo mode).
    stem_solo: Option<usize>,

    // WAV export
    /// True while an export is running.
    exporting: bool,
    /// Export progress in [0.0, 1.0]; polled from the shared atomic in StatusTick.
    export_progress: f32,
    /// Shared atomic written by the export task.
    export_progress_atomic: Option<Arc<AtomicU32>>,
    /// Number of loop repetitions to include when exporting with a loop.
    export_repetitions: u32,
    playback_time_display: PlaybackTimeDisplay,
}

#[derive(Debug, Clone, Copy)]
struct AccentTransition {
    from: theme::AccentPalette,
    to: theme::AccentPalette,
    started_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaybackTimeDisplay {
    Total,
    Remaining,
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum Message {
    // File loading
    LoadFile,
    FileSelected(PathBuf),
    FileDialogCancelled,

    // 30 Hz timer tick -- drains the engine status channel.
    StatusTick,

    // Transport
    Play,
    Pause,
    Stop,
    /// Seek to a normalized position in [0.0, 1.0].
    Seek(f64),
    TogglePlaybackTimeDisplay,

    // Search
    SearchQueryChanged(String),
    SearchSubmit,
    SearchResultsReceived(Vec<SearchResult>),
    SearchFailed(String),

    // YouTube download
    DownloadStart(String), // video_id
    DownloadComplete(PathBuf),
    DownloadFailed(String),

    // Pitch controls
    SetSourceRoot(Key),
    SetSourceScale(Scale),
    SetTargetRoot(Key),
    SetTargetScale(Scale),
    /// Manual semitone override slider.
    SetSemitoneShift(i32),

    // Tempo controls
    SetTempoRatio(f64),
    RhythmAnalyzed(Option<RhythmAnalysis>),
    AdjustDetectedTempo(f64),
    TargetBpmChanged(String),
    TapTempo,

    // Loop
    SetLoopIn,
    SetLoopOut,
    ToggleLoop,
    SetLoopDelay(u32),
    ClearLoop,
    ToggleCountIn,
    ToggleCountInOnLoop,
    SetCountInBars(u8),
    ToggleMetronome,

    // Waveform widget
    /// Seek to normalised [0,1] position (from overview click).
    WaveformSeek(f64),
    /// Shift+click on waveform sets loop-in (normalised track position).
    WaveformSetLoopIn(f64),
    /// Alt+click on waveform sets loop-out (normalised track position).
    WaveformSetLoopOut(f64),
    /// Hover position in track-normalized [0,1] (None = cursor left).
    WaveformHover(Option<f64>),
    /// Zoom/pan changed by scroll wheel: (zoom, offset_norm).
    WaveformViewChanged(f64, f64),
    /// Scrub started -- carries the initial seek position. Pauses playback.
    ScrubStart(Duration),
    /// Scrub moved to a new position.
    ScrubMove(Duration),
    /// Scrub released -- resumes playback if it was playing before.
    ScrubEnd,

    // Metadata
    MetadataLoaded(u64, TrackMetadata),
    CoverArtFetched(u64, Vec<u8>),
    AccentColorsExtracted(u64, AccentColors),

    // Spotify enrichment
    /// Trigger a manual Spotify metadata lookup for the current track.
    SpotifySearch,
    /// Result of a Spotify enrichment fetch (None = not found or error).
    SpotifyEnriched(Option<SpotifyTrackInfo>),

    // Stem separation
    /// Start demucs separation for the current track.
    SeparateTrack,
    /// Demucs finished (Ok) or failed (Err).
    StemsReady(Result<StemPaths, String>),
    /// Switch engine back to the original single-track audio.
    StemSwitchToOriginal,
    /// Adjust per-stem volume (0.0 - 1.0). idx: 0=Vocals 1=Drums 2=Bass 3=Other.
    StemVolumeChanged {
        idx: usize,
        vol: f32,
    },
    /// Toggle mute for a stem.
    StemToggleMute(usize),
    /// Solo one stem (unmute it, mute all others). If already soloed, un-solo.
    StemSolo(usize),

    // WAV export
    /// Open a save-file dialog and start export.
    ExportTrack,
    /// User picked a save path -- begin the actual export.
    ExportPathSelected(PathBuf),
    /// Export finished (Ok) or failed (Err).
    ExportDone(Result<(), String>),
    // Keyboard shortcuts
    /// Toggle between play and pause based on current transport state.
    TogglePlayPause,
    /// Seek forward (positive) or backward (negative) by the given number of seconds.
    SeekRelative(f64),
    /// Nudge the tempo ratio up or down (clamped to [0.25, 2.0]).
    StepTempo(f64),
    /// Nudge the semitone pitch shift up or down (clamped to [-12, 12]).
    StepPitch(i32),
    /// Focus the search text input.
    FocusSearch,
    /// Toggle the keyboard shortcut help overlay.
    ToggleHelpOverlay,
    /// Escape key: close help overlay if open, otherwise stop playback.
    KeyboardEscape,
    /// No-op: used to satisfy type system when a widget callback must exist
    /// but should do nothing (e.g., disabled sliders when no track is loaded).
    Noop,
    /// User confirmed install of Python rhythm deps from the startup modal.
    PythonInstallConfirmed,
    /// User dismissed the Python install modal without installing.
    PythonInstallDismissed,
    /// Result of background pip install attempt for Python rhythm backends.
    PythonDepsInstalled(bool),
    /// User clicks Close after install finishes.
    PythonInstallClosed,
    /// Toggle the optional madmom install checkbox.
    ToggleMadmomInstall(bool),
    /// Open the re-run detection popup.
    ShowRedetectModal,
    /// Close the re-run detection popup without re-analyzing.
    DismissRedetectModal,
    /// User changed the preferred backend radio button; persists immediately.
    SetPreferredBackend(AnalysisBackend),
    /// Re-run rhythm detection using the current preferred backend.
    RedetectWithPreferred,
}

// ---------------------------------------------------------------------------
// App impl
// ---------------------------------------------------------------------------

impl Rehear {
    pub fn new() -> (Self, Task<Message>) {
        let cache_dir = directories::ProjectDirs::from("", "", "rehear")
            .map(|p| p.cache_dir().to_path_buf())
            .unwrap_or_else(|| std::env::temp_dir().join("rehear"));

        let spotify_creds = crate::config::load_spotify_credentials();
        let demucs_available = is_demucs_available();
        let python_rhythm_available = is_python_rhythm_available();
        let has_python_installer = detect_python_installer();
        let force_reinstall = std::env::var("REHEAR_FORCE_REINSTALL").is_ok();
        // Always check package status when forcing reinstall; otherwise only when not ready.
        let python_package_status = if !python_rhythm_available || force_reinstall {
            check_python_packages()
        } else {
            Vec::new()
        };
        let settings = load_settings();
        let preferred_backend = settings.analysis.preferred_backend
            .as_deref()
            .map(AnalysisBackend::from_settings_str)
            .unwrap_or(AnalysisBackend::BeatThis);
        let engine = Engine::new();
        let state = Self {
            engine,
            track_name: None,
            current_path: None,
            loading: false,
            last_seek: None,
            search_query: String::new(),
            search_results: Vec::new(),
            searching: false,
            search_error: None,
            downloading: None,
            download_error: None,
            cache_dir,
            source_key: None,
            target_key: None,
            semitone_shift: 0,
            tempo_ratio: 1.0,
            detected_bpm: None,
            detecting_bpm: false,
            rhythm_backend: None,
            target_bpm: None,
            target_bpm_str: String::new(),
            tap_times: Vec::new(),
            loop_enabled: false,
            loop_in: None,
            loop_out: None,
            loop_delay_ms: 0,
            count_in_enabled: false,
            count_in_on_loop: false,
            count_in_bars: 1,
            metronome_enabled: false,
            playback_pos: 0.0,
            transport: None,
            peaks: None,
            waveform_samples: None,
            waveform_sample_rate: 0,
            waveform_hover: None,
            waveform_hover_norm: None,
            waveform_zoom: 1.0,
            waveform_offset: 0.0,
            beat_grid_offset_secs: 0.0,
            beats_per_bar: 4,
            downbeat_phase: 0,
            beat_times: Arc::new(Vec::new()),
            downbeat_times: Arc::new(Vec::new()),
            tempo_sections: Arc::new(Vec::new()),
            current_section_idx: None,
            scrubbing: false,
            was_playing_before_scrub: false,
            track_metadata: None,
            accent_colors: None,
            accent_palette: theme::AccentPalette::DEFAULT,
            accent_transition: None,
            cover_art: None,
            show_help: false,
            cover_art_loading: false,
            youtube_video_id: None,
            track_load_id: 0,
            spotify_creds,
            spotify_loading: false,
            source_key_from_spotify: false,
            bpm_from_spotify: false,
            demucs_available,
            python_rhythm_available,
            python_deps_installing: false,
            show_python_install_modal: (!python_rhythm_available || force_reinstall) && has_python_installer.is_some(),
            python_package_status,
            install_madmom: true,
            show_redetect_modal: false,
            redetect_package_cache: Vec::new(),
            preferred_backend,
            python_install_log: Arc::new(Mutex::new(Vec::new())),
            python_install_log_snapshot: Vec::new(),
            python_install_result: None,
            separating: false,
            separation_progress: 0.0,
            separation_progress_atomic: None,
            stems_paths: None,
            stems_active: false,
            stem_volumes: [1.0; 4],
            stem_muted: [false; 4],
            stem_solo: None,
            exporting: false,
            export_progress: 0.0,
            export_progress_atomic: None,
            export_repetitions: 10,
            playback_time_display: PlaybackTimeDisplay::Total,
        };

        (state, Task::none())
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            iced::time::every(Duration::from_millis(33)).map(|_| Message::StatusTick),
            iced::event::listen_with(|event, _status, _window| {
                if let iced::Event::Keyboard(keyboard::Event::KeyPressed {
                    key, modifiers, ..
                }) = event
                {
                    handle_key(key, modifiers)
                } else {
                    None
                }
            }),
        ])
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            // -- File loading -----------------------------------------------
            Message::LoadFile => {
                debug!("opening file dialog");
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .add_filter(
                                "Audio",
                                &["mp3", "flac", "wav", "ogg", "aac", "m4a", "opus"],
                            )
                            .pick_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    |opt| match opt {
                        Some(path) => Message::FileSelected(path),
                        None => Message::FileDialogCancelled,
                    },
                );
            }

            Message::FileSelected(path) => {
                self.track_load_id = self.track_load_id.wrapping_add(1);
                let track_id = self.track_load_id;
                self.track_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string);
                self.current_path = Some(path.clone());
                self.loading = true;
                self.transport = None;
                self.playback_pos = 0.0;
                self.detected_bpm = None;
                self.detecting_bpm = false;
                self.rhythm_backend = None;
                self.peaks = None;
                self.waveform_samples = None;
                self.waveform_sample_rate = 0;
                self.waveform_zoom = 1.0;
                self.waveform_offset = 0.0;
                self.beat_grid_offset_secs = 0.0;
                self.beats_per_bar = 4;
                self.downbeat_phase = 0;
                self.beat_times = Arc::new(Vec::new());
                self.downbeat_times = Arc::new(Vec::new());
                self.tempo_sections = Arc::new(Vec::new());
                self.current_section_idx = None;
                self.waveform_hover = None;
                self.waveform_hover_norm = None;
                self.track_metadata = None;
                self.accent_colors = None;
                self.accent_transition = None;
                self.cover_art = None;
                self.cover_art_loading = false;
                self.youtube_video_id = None;
                self.source_key = None;
                self.spotify_loading = false;
                self.source_key_from_spotify = false;
                self.bpm_from_spotify = false;
                self.separating = false;
                self.separation_progress = 0.0;
                self.separation_progress_atomic = None;
                self.stems_paths = None;
                self.stems_active = false;
                self.stem_volumes = [1.0; 4];
                self.stem_muted = [false; 4];
                self.stem_solo = None;
                info!(name = ?self.track_name, "file selected");
                self.engine.send(EngineCommand::LoadFile(path.clone()));
                // Kick off metadata read in a blocking thread.
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || read_local_metadata(&path))
                            .await
                            .unwrap_or_default()
                    },
                    move |meta| Message::MetadataLoaded(track_id, meta),
                );
            }

            Message::FileDialogCancelled => {
                debug!("file dialog cancelled");
            }

            // -- 30 Hz status drain -----------------------------------------
            Message::StatusTick => {
                let mut rhythm_task: Option<Task<Message>> = None;
                self.tick_accent_transition();

                for status in self.engine.drain_status() {
                    // Pick up peak data emitted once after a successful file load.
                    if let Some(loaded) = &status.loaded {
                        self.peaks = Some(Arc::clone(&loaded.peaks));
                        self.waveform_samples = Some(Arc::clone(&loaded.waveform_samples));
                        self.waveform_sample_rate = loaded.sample_rate;
                        self.loading = false;
                        let secs = status.duration.as_secs();
                        info!(
                            duration = format!("{}:{:02}", secs / 60, secs % 60),
                            "track ready"
                        );
                        if rhythm_task.is_none() {
                            self.detecting_bpm = true;
                            self.detected_bpm = None;
                            self.rhythm_backend = None;
                            let mono_samples = Arc::clone(&loaded.waveform_samples);
                            let sample_rate = loaded.sample_rate;
                            let current_path = self.current_path.clone();
                            let beats_per_bar_hint = Some(self.beats_per_bar.max(1));
                            rhythm_task = Some(Task::perform(
                                async move {
                                    tokio::task::spawn_blocking(move || {
                                        current_path
                                            .as_deref()
                                            .and_then(|path| {
                                                analyze_rhythm_file(path, beats_per_bar_hint)
                                            })
                                            .or_else(|| {
                                                analyze_rhythm(
                                                    mono_samples.as_slice(),
                                                    sample_rate,
                                                    beats_per_bar_hint,
                                                )
                                            })
                                    })
                                    .await
                                    .ok()
                                    .flatten()
                                },
                                Message::RhythmAnalyzed,
                            ));
                        }
                    }

                    let seeking = self
                        .last_seek
                        .map_or(false, |t| t.elapsed() < Duration::from_millis(100));
                    if !seeking && status.duration > Duration::ZERO {
                        self.playback_pos =
                            status.position.as_secs_f64() / status.duration.as_secs_f64();
                    }

                    self.stems_active = status.stems_active;
                    self.transport = Some(status);
                }

                // Poll separation progress from the shared atomic.
                if self.separating {
                    if let Some(ref atomic) = self.separation_progress_atomic {
                        self.separation_progress = f32::from_bits(atomic.load(Ordering::Relaxed));
                    }
                }

                // Poll export progress from the shared atomic.
                if self.exporting {
                    if let Some(ref atomic) = self.export_progress_atomic {
                        self.export_progress = f32::from_bits(atomic.load(Ordering::Relaxed));
                    }
                }

                // When a target BPM is set and tempo sections exist, reapply the
                // tempo ratio whenever playback crosses a section boundary.
                if self.target_bpm.is_some() && !self.tempo_sections.is_empty() {
                    let new_idx = self.section_idx_at_pos();
                    if new_idx != self.current_section_idx {
                        self.current_section_idx = new_idx;
                        self.apply_bpm_ratio();
                        self.sync_count_in();
                    }
                }

                // Poll install log lines while a Python install is in progress.
                if self.python_deps_installing {
                    if let Ok(l) = self.python_install_log.lock() {
                        self.python_install_log_snapshot = l.clone();
                    }
                }

                let is_playing = self
                    .transport
                    .as_ref()
                    .is_some_and(|t| t.state == PlaybackState::Playing);

                // Auto-scroll the detail waveform to keep the cursor visible
                // during active playback when zoomed in and not currently scrubbing.
                if is_playing && !self.scrubbing && self.waveform_zoom > 1.0 + 1e-6 {
                    let pos = self.playback_pos;
                    let visible_end = self.waveform_offset + 1.0 / self.waveform_zoom;
                    if pos < self.waveform_offset || pos > visible_end {
                        self.waveform_offset = (pos - 0.5 / self.waveform_zoom)
                            .clamp(0.0, (1.0 - 1.0 / self.waveform_zoom).max(0.0));
                    }
                }

                if let Some(task) = rhythm_task {
                    return task;
                }
            }

            // -- Transport --------------------------------------------------
            Message::Play => {
                debug!("transport: play");
                self.engine.send(EngineCommand::Play);
            }
            Message::Pause => {
                debug!("transport: pause");
                self.engine.send(EngineCommand::Pause);
            }
            Message::Stop => {
                debug!("transport: stop");
                self.engine.send(EngineCommand::Stop);
                self.playback_pos = 0.0;
            }
            Message::Seek(norm) => {
                debug!(norm, "seek");
                self.playback_pos = norm;
                self.last_seek = Some(Instant::now());
                if let Some(ref t) = self.transport {
                    if t.duration > Duration::ZERO {
                        let pos = Duration::from_secs_f64(norm * t.duration.as_secs_f64());
                        self.engine.send(EngineCommand::Seek(pos));
                    }
                }
            }
            Message::TogglePlaybackTimeDisplay => {
                self.playback_time_display = match self.playback_time_display {
                    PlaybackTimeDisplay::Total => PlaybackTimeDisplay::Remaining,
                    PlaybackTimeDisplay::Remaining => PlaybackTimeDisplay::Total,
                };
            }

            // -- Search -----------------------------------------------------
            Message::SearchQueryChanged(q) => {
                self.search_query = q;
            }
            Message::SearchSubmit => {
                let query = self.search_query.trim().to_string();
                if query.is_empty() || self.searching {
                    return Task::none();
                }
                self.search_results.clear();
                self.search_error = None;
                if looks_like_local_file(&query) {
                    let path = expand_path(&query);
                    return self.update(Message::FileSelected(path));
                }
                // YouTube search
                self.searching = true;
                info!(%query, "submitting YouTube search");
                return Task::perform(async move { youtube::search(&query).await }, |result| {
                    match result {
                        Ok(results) => Message::SearchResultsReceived(results),
                        Err(e) => Message::SearchFailed(e.to_string()),
                    }
                });
            }
            Message::SearchResultsReceived(results) => {
                info!(count = results.len(), "search results received");
                self.searching = false;
                self.search_results = results;
                self.search_error = None;
            }
            Message::SearchFailed(err) => {
                self.searching = false;
                self.search_error = Some(err.clone());
                info!(err, "YouTube search failed");
            }

            // -- YouTube download -------------------------------------------
            Message::DownloadStart(video_id) => {
                if self.downloading.is_some() {
                    return Task::none();
                }
                self.downloading = Some(video_id.clone());
                self.download_error = None;
                let cache_dir = self.cache_dir.clone();
                info!(%video_id, "starting download");
                return Task::perform(
                    async move { youtube::download(&video_id, &cache_dir).await },
                    |result| match result {
                        Ok(path) => Message::DownloadComplete(path),
                        Err(e) => Message::DownloadFailed(e.to_string()),
                    },
                );
            }
            Message::DownloadComplete(path) => {
                self.track_load_id = self.track_load_id.wrapping_add(1);
                let track_id = self.track_load_id;
                info!(path = %path.display(), "download complete, loading file");
                // Stash video ID before clearing downloading state.
                let video_id = self.downloading.clone();
                self.downloading = None;
                self.track_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string);
                self.current_path = Some(path.clone());
                self.loading = true;
                self.transport = None;
                self.playback_pos = 0.0;
                self.detected_bpm = None;
                self.detecting_bpm = false;
                self.rhythm_backend = None;
                self.peaks = None;
                self.waveform_samples = None;
                self.waveform_sample_rate = 0;
                self.waveform_zoom = 1.0;
                self.waveform_offset = 0.0;
                self.beat_grid_offset_secs = 0.0;
                self.beats_per_bar = 4;
                self.downbeat_phase = 0;
                self.beat_times = Arc::new(Vec::new());
                self.downbeat_times = Arc::new(Vec::new());
                self.tempo_sections = Arc::new(Vec::new());
                self.current_section_idx = None;
                self.waveform_hover = None;
                self.waveform_hover_norm = None;
                self.track_metadata = None;
                self.accent_colors = None;
                self.accent_transition = None;
                self.cover_art = None;
                self.cover_art_loading = video_id.is_some();
                self.youtube_video_id = video_id.clone();
                self.source_key = None;
                self.spotify_loading = false;
                self.source_key_from_spotify = false;
                self.bpm_from_spotify = false;
                self.separating = false;
                self.separation_progress = 0.0;
                self.separation_progress_atomic = None;
                self.stems_paths = None;
                self.stems_active = false;
                self.stem_volumes = [1.0; 4];
                self.stem_muted = [false; 4];
                self.stem_solo = None;
                self.engine.send(EngineCommand::LoadFile(path.clone()));
                // For YouTube tracks, read embedded tags (title from yt-dlp metadata)
                // and also kick off thumbnail fetch.
                let meta_path = path.clone();
                let meta_task = Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || read_local_metadata(&meta_path))
                            .await
                            .unwrap_or_default()
                    },
                    move |meta| Message::MetadataLoaded(track_id, meta),
                );
                if let Some(vid) = video_id {
                    let thumb_task = Task::perform(
                        async move { fetch_youtube_thumbnail(&vid).await.unwrap_or_default() },
                        move |bytes| Message::CoverArtFetched(track_id, bytes),
                    );
                    return Task::batch([meta_task, thumb_task]);
                }
                return meta_task;
            }
            Message::DownloadFailed(err) => {
                self.download_error = Some(err.clone());
                self.downloading = None;
                info!(err, "download failed");
            }

            // -- Pitch controls ---------------------------------------------
            Message::SetSourceRoot(root) => {
                let scale = self.source_key.map(|k| k.scale).unwrap_or(Scale::Major);
                self.source_key = Some(MusicalKey::new(root, scale));
                self.apply_key_shift();
            }
            Message::SetSourceScale(scale) => {
                let root = self.source_key.map(|k| k.root).unwrap_or(Key::C);
                self.source_key = Some(MusicalKey::new(root, scale));
                self.apply_key_shift();
            }
            Message::SetTargetRoot(root) => {
                let scale = self.target_key.map(|k| k.scale).unwrap_or(Scale::Major);
                self.target_key = Some(MusicalKey::new(root, scale));
                self.apply_key_shift();
            }
            Message::SetTargetScale(scale) => {
                let root = self.target_key.map(|k| k.root).unwrap_or(Key::C);
                self.target_key = Some(MusicalKey::new(root, scale));
                self.apply_key_shift();
            }
            Message::SetSemitoneShift(shift) => {
                debug!(shift, "manual semitone shift");
                self.semitone_shift = shift;
                self.engine.send(EngineCommand::SetPitchShift(shift as i8));
            }

            // -- Tempo controls --------------------------------------------
            Message::SetTempoRatio(ratio) => {
                debug!(ratio, "tempo ratio changed");
                self.tempo_ratio = ratio;
                self.engine.send(EngineCommand::SetTempoRatio(ratio));
            }

            Message::RhythmAnalyzed(analysis) => {
                self.detecting_bpm = false;
                match analysis {
                    Some(analysis) => {
                        // When sections exist, use the first section's BPM as the primary
                        // detected BPM -- it's more accurate than the global median average.
                        self.detected_bpm = Some(
                            analysis.tempo_sections.first()
                                .map(|s| s.bpm)
                                .unwrap_or(analysis.bpm)
                        );
                        self.rhythm_backend = Some(analysis.backend);
                        self.beat_grid_offset_secs = analysis.beat_offset_secs;
                        self.beats_per_bar = analysis.beats_per_bar.max(1);
                        self.downbeat_phase = analysis
                            .downbeat_phase
                            .min(self.beats_per_bar.saturating_sub(1));
                        let (norm_beats, norm_downbeats) = normalize_beat_events(
                            &analysis.beat_times,
                            &analysis.downbeat_times,
                        );
                        self.beat_times = Arc::new(norm_beats);
                        self.downbeat_times = Arc::new(norm_downbeats);
                        self.tempo_sections = Arc::new(analysis.tempo_sections.clone());
                        self.current_section_idx = None;
                        info!(
                            bpm = analysis.bpm,
                            beat_offset_secs = analysis.beat_offset_secs,
                            beats_per_bar = analysis.beats_per_bar,
                            downbeat_phase = analysis.downbeat_phase,
                            tempo_section_count = analysis.tempo_sections.len(),
                            "rhythm analysis complete"
                        );
                    }
                    None => {
                        self.detected_bpm = None;
                        self.rhythm_backend = None;
                        self.beat_grid_offset_secs = 0.0;
                        self.downbeat_phase = 0;
                        self.beat_times = Arc::new(Vec::new());
                        self.downbeat_times = Arc::new(Vec::new());
                        self.tempo_sections = Arc::new(Vec::new());
                self.current_section_idx = None;
                        info!("rhythm analysis returned no result");
                    }
                }
                // If a target BPM was already set, apply the ratio now.
                self.apply_bpm_ratio();
                // Push updated BPM to engine for count-in.
                self.sync_count_in();
            }

            Message::AdjustDetectedTempo(multiplier) => {
                if let Some(bpm) = self.detected_bpm {
                    let adjusted = (bpm * multiplier).clamp(20.0, 400.0);
                    self.bpm_from_spotify = false;
                    if let Some(path) = self.current_path.clone() {
                        let beats_per_bar_hint = Some(self.beats_per_bar.max(1));
                        return Task::perform(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    analyze_rhythm_file_with_bpm(
                                        &path,
                                        adjusted,
                                        beats_per_bar_hint,
                                    )
                                })
                                .await
                                .ok()
                                .flatten()
                            },
                            Message::RhythmAnalyzed,
                        );
                    }
                    if let Some(samples) = self.waveform_samples.clone() {
                        let sample_rate = self.waveform_sample_rate;
                        let beats_per_bar_hint = Some(self.beats_per_bar.max(1));
                        return Task::perform(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    analyze_rhythm_with_bpm(
                                        samples.as_slice(),
                                        sample_rate,
                                        adjusted,
                                        beats_per_bar_hint,
                                    )
                                })
                                .await
                                .ok()
                                .flatten()
                            },
                            Message::RhythmAnalyzed,
                        );
                    }
                    self.detected_bpm = Some((adjusted * 10.0).round() / 10.0);
                    self.apply_bpm_ratio();
                    self.sync_count_in();
                }
            }

            Message::TargetBpmChanged(s) => {
                self.target_bpm_str = s.clone();
                // Accept values in [20, 400]; clear on invalid input.
                self.target_bpm = s
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|&b| b >= 20.0 && b <= 400.0);
                self.apply_bpm_ratio();
            }

            Message::TapTempo => {
                let now = Instant::now();
                // Discard taps older than 3 s (new phrase or user paused).
                self.tap_times
                    .retain(|t| t.elapsed() < Duration::from_secs(3));
                self.tap_times.push(now);

                if self.tap_times.len() >= 2 {
                    let intervals: Vec<f64> = self
                        .tap_times
                        .windows(2)
                        .map(|w| w[1].duration_since(w[0]).as_secs_f64())
                        .collect();
                    let avg = intervals.iter().sum::<f64>() / intervals.len() as f64;
                    if avg > 0.0 {
                        let bpm = (60.0 / avg * 10.0).round() / 10.0; // one decimal
                        info!(bpm, taps = self.tap_times.len(), "tap tempo");
                        self.detected_bpm = Some(bpm);
                        self.detecting_bpm = false;
                        self.apply_bpm_ratio();
                    }
                }
            }

            // -- Loop / count-in -------------------------------------------
            Message::SetLoopIn => {
                if let Some(ref t) = self.transport {
                    let pos = t.position;
                    self.loop_in = Some(pos);
                    info!(pos_secs = pos.as_secs_f64(), "loop in point set");
                    self.sync_loop_region();
                }
            }
            Message::SetLoopOut => {
                if let Some(ref t) = self.transport {
                    let pos = t.position;
                    self.loop_out = Some(pos);
                    info!(pos_secs = pos.as_secs_f64(), "loop out point set");
                    self.sync_loop_region();
                }
            }
            Message::ToggleLoop => {
                self.loop_enabled = !self.loop_enabled;
                debug!(enabled = self.loop_enabled, "loop toggled");
                self.sync_loop_region();
                self.sync_count_in();
            }
            Message::SetLoopDelay(ms) => {
                debug!(ms, "loop delay changed");
                self.loop_delay_ms = ms;
                self.engine
                    .send(EngineCommand::SetLoopDelay(Duration::from_millis(
                        ms as u64,
                    )));
            }
            Message::ClearLoop => {
                self.loop_in = None;
                self.loop_out = None;
                self.engine.send(EngineCommand::SetLoopRegion(None));
                info!("loop region cleared");
            }
            Message::ToggleCountIn => {
                self.count_in_enabled = !self.count_in_enabled;
                debug!(enabled = self.count_in_enabled, "count-in toggled");
                self.sync_count_in();
            }
            Message::ToggleCountInOnLoop => {
                self.count_in_on_loop = !self.count_in_on_loop;
                debug!(enabled = self.count_in_on_loop, "loop count-in toggled");
                self.sync_count_in();
            }
            Message::SetCountInBars(bars) => {
                debug!(bars, "count-in bars changed");
                self.count_in_bars = bars;
                self.sync_count_in();
            }
            Message::ToggleMetronome => {
                self.metronome_enabled = !self.metronome_enabled;
                debug!(enabled = self.metronome_enabled, "metronome toggled");
                self.sync_count_in();
            }

            // -- Waveform widget --------------------------------------------
            Message::WaveformSeek(norm) => {
                return self.update(Message::Seek(norm));
            }
            Message::WaveformSetLoopIn(norm) => {
                if let Some(ref t) = self.transport {
                    if t.duration > Duration::ZERO {
                        self.loop_in =
                            Some(Duration::from_secs_f64(norm * t.duration.as_secs_f64()));
                        self.sync_loop_region();
                        debug!(norm, "waveform loop-in set");
                    }
                }
            }
            Message::WaveformSetLoopOut(norm) => {
                if let Some(ref t) = self.transport {
                    if t.duration > Duration::ZERO {
                        self.loop_out =
                            Some(Duration::from_secs_f64(norm * t.duration.as_secs_f64()));
                        self.sync_loop_region();
                        debug!(norm, "waveform loop-out set");
                    }
                }
            }
            Message::WaveformHover(t) => {
                self.waveform_hover_norm = t;
                self.waveform_hover = match (t, self.transport.as_ref()) {
                    (Some(norm), Some(transport)) if transport.duration > Duration::ZERO => Some(
                        Duration::from_secs_f64(norm * transport.duration.as_secs_f64()),
                    ),
                    _ => None,
                };
            }
            Message::WaveformViewChanged(zoom, offset) => {
                self.waveform_zoom = zoom;
                self.waveform_offset = offset;
            }
            Message::ScrubStart(pos) => {
                self.was_playing_before_scrub = self
                    .transport
                    .as_ref()
                    .map_or(false, |t| t.state == PlaybackState::Playing);
                self.scrubbing = true;
                self.engine.send(EngineCommand::Pause);
                self.last_seek = Some(Instant::now());
                if let Some(ref t) = self.transport {
                    if t.duration > Duration::ZERO {
                        self.playback_pos = pos.as_secs_f64() / t.duration.as_secs_f64();
                    }
                }
                self.engine.send(EngineCommand::Seek(pos));
            }
            Message::ScrubMove(pos) => {
                self.last_seek = Some(Instant::now());
                if let Some(ref t) = self.transport {
                    if t.duration > Duration::ZERO {
                        self.playback_pos = pos.as_secs_f64() / t.duration.as_secs_f64();
                    }
                }
                self.engine.send(EngineCommand::Seek(pos));
            }
            Message::ScrubEnd => {
                self.scrubbing = false;
                if self.was_playing_before_scrub {
                    self.engine.send(EngineCommand::Play);
                }
            }

            // -- Metadata ---------------------------------------------------
            Message::MetadataLoaded(track_id, meta) => {
                if track_id != self.track_load_id {
                    return Task::none();
                }
                debug!(
                    title = ?meta.title,
                    artist = ?meta.artist,
                    has_art = meta.cover_art.is_some(),
                    "metadata loaded"
                );
                let mut tasks: Vec<Task<Message>> = Vec::new();

                // If embedded art arrived with the metadata, use it immediately
                // (highest priority: embedded > YouTube thumbnail > MusicBrainz).
                if let Some(ref bytes) = meta.cover_art {
                    self.cover_art = Some(iced::widget::image::Handle::from_bytes(bytes.clone()));
                    self.cover_art_loading = false;
                    tasks.push(self.extract_accent_task(track_id, bytes.clone()));
                }

                // If we have artist + title but still no art, try MusicBrainz.
                if self.cover_art.is_none() && meta.artist.is_some() && meta.title.is_some() {
                    let artist = meta.artist.clone().unwrap();
                    let title = meta.title.clone().unwrap();
                    self.cover_art_loading = true;
                    tasks.push(Task::perform(
                        async move {
                            fetch_musicbrainz_art(&artist, &title)
                                .await
                                .unwrap_or_default()
                        },
                        move |bytes| Message::CoverArtFetched(track_id, bytes),
                    ));
                } else if meta.cover_art.is_none() {
                    self.set_track_accent_colors(None);
                }

                // Auto-trigger Spotify enrichment when credentials are available.
                if let Some(creds) = self.spotify_creds.clone() {
                    let title = meta.title.clone().or_else(|| self.track_name.clone());
                    if let Some(title) = title {
                        let artist = meta.artist.clone();
                        self.spotify_loading = true;
                        tasks.push(Task::perform(
                            async move {
                                match enrich_track(&creds, artist.as_deref(), &title).await {
                                    Ok(info) => info,
                                    Err(e) => {
                                        tracing::warn!(err = %e, "spotify enrichment failed");
                                        None
                                    }
                                }
                            },
                            Message::SpotifyEnriched,
                        ));
                    }
                }

                self.track_metadata = Some(meta);
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }

            Message::SpotifySearch => {
                if let Some(creds) = self.spotify_creds.clone() {
                    let title = self
                        .track_metadata
                        .as_ref()
                        .and_then(|m| m.title.clone())
                        .or_else(|| self.track_name.clone());
                    if let Some(title) = title {
                        let artist = self.track_metadata.as_ref().and_then(|m| m.artist.clone());
                        self.spotify_loading = true;
                        return Task::perform(
                            async move {
                                match enrich_track(&creds, artist.as_deref(), &title).await {
                                    Ok(info) => info,
                                    Err(e) => {
                                        tracing::warn!(err = %e, "spotify: manual search failed");
                                        None
                                    }
                                }
                            },
                            Message::SpotifyEnriched,
                        );
                    }
                }
            }

            Message::SpotifyEnriched(info) => {
                self.spotify_loading = false;
                if let Some(ref track) = info {
                    debug!(
                        id = %track.track_id,
                        bpm = ?track.bpm,
                        key = ?track.key,
                        "spotify enrichment received"
                    );
                    // Populate source key only if the user has not set it manually.
                    if self.source_key.is_none() {
                        if let Some(key) = track.key {
                            self.source_key = Some(key);
                            self.source_key_from_spotify = true;
                            self.apply_key_shift();
                        }
                    }
                    // Populate detected BPM only if local analysis has not yet finished.
                    if self.detected_bpm.is_none() {
                        if let Some(bpm) = track.bpm {
                            self.detected_bpm = Some(bpm);
                            self.bpm_from_spotify = true;
                            self.apply_bpm_ratio();
                            self.sync_count_in();
                        }
                    }
                    if let Some(time_signature) = track.time_signature {
                        self.beats_per_bar = time_signature.clamp(1, 12);
                        self.downbeat_phase = self
                            .downbeat_phase
                            .min(self.beats_per_bar.saturating_sub(1));
                    }
                } else {
                    debug!("spotify: no match found");
                }
            }

            Message::CoverArtFetched(track_id, bytes) => {
                if track_id != self.track_load_id {
                    return Task::none();
                }
                self.cover_art_loading = false;
                if !bytes.is_empty() {
                    self.cover_art = Some(iced::widget::image::Handle::from_bytes(bytes.clone()));
                    return self.extract_accent_task(track_id, bytes);
                } else {
                    self.set_track_accent_colors(None);
                }
            }

            Message::AccentColorsExtracted(track_id, colors) => {
                if track_id != self.track_load_id {
                    return Task::none();
                }
                self.set_track_accent_colors(Some(colors));
            }

            // -- Stem separation -------------------------------------------
            Message::SeparateTrack => {
                if let Some(path) = self.current_path.clone() {
                    let cache_dir = self.cache_dir.clone();

                    // If already cached, load immediately without re-running demucs.
                    if let Some(cached) = cached_stems(&path, &cache_dir) {
                        info!("using cached stems");
                        self.stems_paths = Some(cached.clone());
                        self.engine.send(EngineCommand::LoadStems {
                            vocals: cached.vocals,
                            drums: cached.drums,
                            bass: cached.bass,
                            other: cached.other,
                        });
                        return Task::none();
                    }

                    let progress_atomic = Arc::new(AtomicU32::new(0));
                    self.separation_progress_atomic = Some(Arc::clone(&progress_atomic));
                    self.separating = true;
                    self.separation_progress = 0.0;

                    return Task::perform(
                        async move {
                            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<f32>();
                            // Forward progress updates to the shared atomic.
                            let pa = Arc::clone(&progress_atomic);
                            tokio::spawn(async move {
                                while let Some(pct) = rx.recv().await {
                                    pa.store(pct.to_bits(), Ordering::Relaxed);
                                }
                            });
                            separate_stems(path, cache_dir, tx)
                                .await
                                .map_err(|e| e.to_string())
                        },
                        Message::StemsReady,
                    );
                }
            }

            Message::StemsReady(result) => {
                self.separating = false;
                self.separation_progress_atomic = None;
                match result {
                    Ok(paths) => {
                        info!("stem separation complete, activating stems");
                        self.stems_paths = Some(paths.clone());
                        self.engine.send(EngineCommand::LoadStems {
                            vocals: paths.vocals,
                            drums: paths.drums,
                            bass: paths.bass,
                            other: paths.other,
                        });
                    }
                    Err(e) => {
                        info!(err = %e, "stem separation failed");
                    }
                }
            }

            Message::StemSwitchToOriginal => {
                self.engine.send(EngineCommand::SwitchToOriginal);
            }

            Message::StemVolumeChanged { idx, vol } => {
                if idx < 4 {
                    self.stem_volumes[idx] = vol;
                    self.engine.send(EngineCommand::SetStemVolume { idx, vol });
                }
            }

            Message::StemToggleMute(idx) => {
                if idx < 4 {
                    // Toggling mute exits solo mode.
                    self.stem_solo = None;
                    self.stem_muted[idx] = !self.stem_muted[idx];
                    self.engine.send(EngineCommand::SetStemMuted {
                        idx,
                        muted: self.stem_muted[idx],
                    });
                }
            }

            Message::StemSolo(idx) => {
                if idx < 4 {
                    if self.stem_solo == Some(idx) {
                        // Un-solo: restore all stems.
                        self.stem_solo = None;
                        for i in 0..4 {
                            self.stem_muted[i] = false;
                            self.engine.send(EngineCommand::SetStemMuted {
                                idx: i,
                                muted: false,
                            });
                        }
                    } else {
                        // Solo this stem: mute all others.
                        self.stem_solo = Some(idx);
                        for i in 0..4 {
                            let muted = i != idx;
                            self.stem_muted[i] = muted;
                            self.engine
                                .send(EngineCommand::SetStemMuted { idx: i, muted });
                        }
                    }
                }
            }

            // -- WAV export ------------------------------------------------
            Message::ExportTrack => {
                if self.exporting || self.current_path.is_none() {
                    return Task::none();
                }
                // Build a default filename from metadata.
                let default_name = {
                    let artist = self
                        .track_metadata
                        .as_ref()
                        .and_then(|m| m.artist.as_deref())
                        .unwrap_or("Unknown");
                    let title = self
                        .track_metadata
                        .as_ref()
                        .and_then(|m| m.title.as_deref())
                        .or(self.track_name.as_deref())
                        .unwrap_or("track");
                    let key = self
                        .target_key
                        .or(self.source_key)
                        .map(|k| k.to_string())
                        .unwrap_or_default();
                    let bpm = self
                        .target_bpm
                        .or(self.detected_bpm)
                        .map(|b| format!("{:.0}bpm", b))
                        .unwrap_or_default();
                    let suffix = match (key.is_empty(), bpm.is_empty()) {
                        (false, false) => format!(" ({key} {bpm})"),
                        (false, true) => format!(" ({key})"),
                        (true, false) => format!(" ({bpm})"),
                        (true, true) => String::new(),
                    };
                    format!("{artist} - {title}{suffix}.wav")
                };
                return Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_file_name(&default_name)
                            .add_filter("WAV audio", &["wav"])
                            .save_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    |opt| match opt {
                        Some(path) => Message::ExportPathSelected(path),
                        None => Message::FileDialogCancelled,
                    },
                );
            }

            Message::ExportPathSelected(output_path) => {
                let source_path = match self.current_path.clone() {
                    Some(p) => p,
                    None => return Task::none(),
                };

                let loop_region = if self.loop_enabled {
                    match (self.loop_in, self.loop_out) {
                        (Some(a), Some(b)) => {
                            let (s, e) = if a <= b { (a, b) } else { (b, a) };
                            Some((s, e))
                        }
                        _ => None,
                    }
                } else {
                    None
                };

                let count_in = if self.count_in_enabled {
                    let bpm = self.detected_bpm.unwrap_or(120.0);
                    Some(ExportCountInConfig {
                        bars: self.count_in_bars,
                        bpm,
                        beats_per_bar: 4,
                    })
                } else {
                    None
                };

                let stem_mix = if self.stems_active {
                    self.stems_paths.as_ref().map(|paths| ExportStemMixConfig {
                        paths: paths.clone(),
                        volumes: self.stem_volumes,
                        muted: self.stem_muted,
                    })
                } else {
                    None
                };

                let config = ExportConfig {
                    pitch_shift: self.semitone_shift as i8,
                    tempo_ratio: self.tempo_ratio,
                    loop_region,
                    loop_repetitions: self.export_repetitions,
                    loop_delay_ms: self.loop_delay_ms,
                    count_in,
                    stem_mix,
                };

                let progress_atomic = Arc::new(AtomicU32::new(0));
                self.export_progress_atomic = Some(Arc::clone(&progress_atomic));
                self.exporting = true;
                self.export_progress = 0.0;

                info!(?output_path, "starting export");
                return Task::perform(
                    async move {
                        export_track(source_path, config, output_path, progress_atomic)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    Message::ExportDone,
                );
            }

            Message::ExportDone(result) => {
                self.exporting = false;
                self.export_progress_atomic = None;
                match result {
                    Ok(()) => {
                        self.export_progress = 1.0;
                        info!("export finished");
                    }
                    Err(e) => {
                        self.export_progress = 0.0;
                        info!(err = %e, "export failed");
                    }
                }
            }

            // -- Keyboard shortcuts ----------------------------------------
            Message::TogglePlayPause => {
                let is_playing = self
                    .transport
                    .as_ref()
                    .map_or(false, |t| t.state == PlaybackState::Playing);
                debug!(is_playing, "shortcut: toggle play/pause");
                if is_playing {
                    return self.update(Message::Pause);
                } else {
                    return self.update(Message::Play);
                }
            }

            Message::SeekRelative(secs) => {
                if let Some(ref t) = self.transport {
                    if t.duration > Duration::ZERO {
                        let current = t.position.as_secs_f64();
                        let duration = t.duration.as_secs_f64();
                        let new_pos = (current + secs).clamp(0.0, duration);
                        let norm = new_pos / duration;
                        debug!(secs, norm, "shortcut: seek relative");
                        return self.update(Message::Seek(norm));
                    }
                }
            }

            Message::StepTempo(delta) => {
                let new_ratio = (self.tempo_ratio + delta).clamp(0.25, 2.0);
                debug!(delta, new_ratio, "shortcut: step tempo");
                return self.update(Message::SetTempoRatio(new_ratio));
            }

            Message::StepPitch(semitones) => {
                let new_shift = (self.semitone_shift + semitones).clamp(-12, 12);
                debug!(semitones, new_shift, "shortcut: step pitch");
                return self.update(Message::SetSemitoneShift(new_shift));
            }

            Message::FocusSearch => {
                // Programmatic focus requires Task::widget which is not available in this
                // version of iced. The shortcut is accepted; the user must click the
                // search bar to type.  Update if iced exposes widget operations via Task.
                debug!("shortcut: focus search (no-op in this iced version)");
            }

            Message::ToggleHelpOverlay => {
                self.show_help = !self.show_help;
                debug!(show = self.show_help, "shortcut: toggle help overlay");
            }

            Message::KeyboardEscape => {
                if self.show_help {
                    self.show_help = false;
                    debug!("shortcut: escape closed help overlay");
                } else {
                    debug!("shortcut: escape stop");
                    self.engine.send(EngineCommand::Stop);
                    self.playback_pos = 0.0;
                }
            }

            Message::Noop => {}

            Message::PythonInstallDismissed => {
                self.show_python_install_modal = false;
            }

            Message::PythonInstallConfirmed => {
                // Keep modal open -- it transitions to the progress phase.
                self.python_deps_installing = true;
                self.python_install_result = None;
                if let Ok(mut l) = self.python_install_log.lock() {
                    l.clear();
                }
                let log = Arc::clone(&self.python_install_log);
                let install_madmom = self.install_madmom;
                return Task::perform(
                    tokio::task::spawn_blocking(move || {
                        install_python_rhythm_deps(log, install_madmom)
                    }),
                    |result| Message::PythonDepsInstalled(result.unwrap_or(false)),
                );
            }

            Message::ToggleMadmomInstall(val) => {
                self.install_madmom = val;
            }

            Message::PythonDepsInstalled(ok) => {
                self.python_deps_installing = false;
                self.python_rhythm_available = ok || is_python_rhythm_available();
                self.python_install_result = Some(self.python_rhythm_available);
                // Flush final log snapshot.
                if let Ok(l) = self.python_install_log.lock() {
                    self.python_install_log_snapshot = l.clone();
                }
                if self.python_rhythm_available {
                    info!("Python rhythm backend ready after install");
                } else {
                    info!("Python rhythm backend install did not succeed; using native fallback");
                }
            }

            Message::PythonInstallClosed => {
                self.show_python_install_modal = false;
                self.python_install_result = None;
            }

            Message::ShowRedetectModal => {
                self.redetect_package_cache = check_python_packages();
                self.show_redetect_modal = true;
            }

            Message::DismissRedetectModal => {
                self.show_redetect_modal = false;
            }

            Message::SetPreferredBackend(backend) => {
                self.preferred_backend = backend;
                save_settings(&AppSettings {
                    analysis: AnalysisSettings {
                        preferred_backend: Some(backend.to_settings_str().to_string()),
                    },
                });
            }

            Message::RedetectWithPreferred => {
                self.show_redetect_modal = false;
                if let Some(path) = self.current_path.clone() {
                    self.detecting_bpm = true;
                    self.detected_bpm = None;
                    self.rhythm_backend = None;
                    let beats_per_bar_hint = Some(self.beats_per_bar.max(1));
                    let mono_samples = self.waveform_samples.clone();
                    let sample_rate = self.waveform_sample_rate;
                    let backend = self.preferred_backend;
                    return Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                match backend {
                                    AnalysisBackend::Native => mono_samples.and_then(|s| {
                                        analyze_rhythm(s.as_slice(), sample_rate, beats_per_bar_hint)
                                    }),
                                    AnalysisBackend::BeatThis => {
                                        analyze_rhythm_file_with_forced_backend(
                                            &path,
                                            "beat-this",
                                            beats_per_bar_hint,
                                        )
                                        .or_else(|| mono_samples.and_then(|s| {
                                            analyze_rhythm(s.as_slice(), sample_rate, beats_per_bar_hint)
                                        }))
                                    }
                                }
                            })
                            .await
                            .ok()
                            .flatten()
                        },
                        Message::RhythmAnalyzed,
                    );
                }
            }
        }

        Task::none()
    }

    // ---------------------------------------------------------------------------
    // Helpers
    // ---------------------------------------------------------------------------

    fn apply_key_shift(&mut self) {
        if let (Some(src), Some(tgt)) = (self.source_key, self.target_key) {
            let shift = semitone_distance(&src, &tgt);
            info!(shift, src = %src, tgt = %tgt, "key-based pitch shift");
            self.semitone_shift = shift as i32;
            self.engine.send(EngineCommand::SetPitchShift(shift));
        }
    }

    fn extract_accent_task(&self, track_id: u64, image_bytes: Vec<u8>) -> Task<Message> {
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || extract_accent_colors(&image_bytes))
                    .await
                    .unwrap_or_default()
            },
            move |colors| Message::AccentColorsExtracted(track_id, colors),
        )
    }

    fn set_track_accent_colors(&mut self, colors: Option<AccentColors>) {
        self.accent_colors = colors;
        let next = colors
            .map(accent_palette_from_core)
            .unwrap_or(theme::AccentPalette::DEFAULT);
        self.start_accent_transition(next);
    }

    fn start_accent_transition(&mut self, next: theme::AccentPalette) {
        if self.accent_palette == next {
            self.accent_transition = None;
            return;
        }

        self.accent_transition = Some(AccentTransition {
            from: self.accent_palette,
            to: next,
            started_at: Instant::now(),
        });
    }

    fn tick_accent_transition(&mut self) {
        let Some(transition) = self.accent_transition else {
            return;
        };

        let elapsed = transition.started_at.elapsed();
        let t = (elapsed.as_secs_f32() / ACCENT_TRANSITION_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        self.accent_palette = mix_accent_palette(transition.from, transition.to, t);
        if t >= 1.0 {
            self.accent_transition = None;
        }
    }

    fn sync_loop_region(&mut self) {
        if !self.loop_enabled {
            self.engine.send(EngineCommand::SetLoopRegion(None));
            return;
        }
        match (self.loop_in, self.loop_out) {
            (Some(a), Some(b)) => {
                let (start, end) = if a <= b { (a, b) } else { (b, a) };
                self.engine
                    .send(EngineCommand::SetLoopRegion(Some(LoopRegion {
                        start,
                        end,
                    })));
            }
            _ => self.engine.send(EngineCommand::SetLoopRegion(None)),
        }
    }

    /// Index of the tempo section containing the current playback position, if any.
    fn section_idx_at_pos(&self) -> Option<usize> {
        if self.tempo_sections.is_empty() {
            return None;
        }
        let duration_secs = self.transport.as_ref()
            .map(|t| t.duration.as_secs_f64())
            .unwrap_or(0.0);
        if duration_secs <= 0.0 {
            return None;
        }
        let pos_secs = self.playback_pos * duration_secs;
        self.tempo_sections
            .iter()
            .enumerate()
            .find(|(_, s)| pos_secs >= s.start_secs && pos_secs < s.end_secs)
            .map(|(i, _)| i)
            // If past the last section boundary, clamp to last section.
            .or(Some(self.tempo_sections.len() - 1))
    }

    /// BPM of the tempo section at the current playback position, falling back
    /// to the global detected BPM when no sections are present.
    fn effective_source_bpm(&self) -> Option<f64> {
        if self.tempo_sections.is_empty() {
            return self.detected_bpm;
        }
        let idx = self.section_idx_at_pos().unwrap_or(0);
        self.tempo_sections.get(idx).map(|s| s.bpm).or(self.detected_bpm)
    }

    /// Send current count-in configuration to the engine.
    fn sync_count_in(&self) {
        let bars = if self.count_in_enabled {
            self.count_in_bars
        } else {
            0
        };
        let bpm = self.effective_source_bpm().unwrap_or(0.0);
        self.engine.send(EngineCommand::SetCountIn {
            bars,
            on_loop: self.loop_enabled && self.count_in_on_loop,
            bpm,
            beats_per_bar: self.beats_per_bar.max(1),
            beat_offset_secs: self.beat_grid_offset_secs,
            downbeat_phase: self.downbeat_phase,
            tempo_sections: Arc::clone(&self.tempo_sections),
            beat_times: Arc::clone(&self.beat_times),
            downbeat_times: Arc::clone(&self.downbeat_times),
            metronome_enabled: self.metronome_enabled,
        });
    }

    /// If both detected and target BPM are set, compute and apply the tempo ratio.
    /// Uses the current section's BPM as the source when tempo sections are present.
    fn apply_bpm_ratio(&mut self) {
        if let (Some(src), Some(tgt)) = (self.effective_source_bpm(), self.target_bpm) {
            if src > 0.0 {
                let ratio = (tgt / src).clamp(0.25, 2.0);
                debug!(src, tgt, ratio, "BPM ratio applied");
                self.tempo_ratio = ratio;
                self.engine.send(EngineCommand::SetTempoRatio(ratio));
            }
        }
    }

    // ---------------------------------------------------------------------------
    // View
    // ---------------------------------------------------------------------------

    pub fn view(&self) -> Element<'_, Message> {
        let content = responsive(|size| self.view_for_size(size));

        let main: Element<'_, Message> = container(content)
            .style(theme::root)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        if self.show_python_install_modal {
            iced::widget::stack([main, self.build_python_install_modal()]).into()
        } else if self.show_redetect_modal {
            iced::widget::stack([main, self.build_redetect_modal()]).into()
        } else if self.show_help {
            iced::widget::stack([main, self.build_help_overlay()]).into()
        } else {
            main
        }
    }

    fn view_for_size(&self, size: Size) -> Element<'_, Message> {
        let loaded = self.transport.is_some();
        let metrics = LayoutMetrics::from_window(size);
        let accent_palette = self.accent_palette;
        let waveform_palette = waveform::WaveformPalette::from_accent(accent_palette);

        // -- Top bar: album art + track metadata -----------------------------
        let title_str = self
            .track_metadata
            .as_ref()
            .and_then(|m| m.title.as_deref())
            .or_else(|| match (&self.track_name, self.loading) {
                (_, true) => Some("Loading..."),
                (Some(n), false) => Some(n.as_str()),
                (None, false) => None,
            })
            .unwrap_or("No file loaded");

        let artist_str = self
            .track_metadata
            .as_ref()
            .and_then(|m| m.artist.as_deref())
            .unwrap_or("");

        let album_str = self
            .track_metadata
            .as_ref()
            .and_then(|m| m.album.as_deref())
            .unwrap_or("");

        let meta_col = container(
            column![
                text(title_str).size(16),
                text(artist_str).size(12).style(theme::text_dim),
                text(album_str).size(11).style(theme::text_dim),
            ]
            .spacing(3)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .center_y(Length::Fill);

        let top_bar_content: Element<'_, Message> = if let Some(ref handle) = self.cover_art {
            let art = iced::widget::image(handle.clone())
                .width(metrics.now_playing_height)
                .height(metrics.now_playing_height);

            row![art, meta_col]
                .spacing(metrics.section_gap)
                .align_y(iced::alignment::Vertical::Center)
                .width(Length::Fill)
                .into()
        } else {
            let content = if self.cover_art_loading {
                row![
                    container(text("...").size(10).style(theme::text_dim))
                        .width(metrics.now_playing_height)
                        .height(metrics.now_playing_height)
                        .center_x(Length::Shrink)
                        .center_y(Length::Shrink)
                        .style(theme::art_placeholder_tinted(accent_palette)),
                    meta_col,
                ]
                .spacing(metrics.section_gap)
                .align_y(iced::alignment::Vertical::Center)
                .width(Length::Fill)
                .into()
            } else {
                meta_col.into()
            };
            content
        };

        let top_bar = container(top_bar_content)
            .style(theme::now_playing_bar(accent_palette))
            .padding([10, 12])
            .height(metrics.now_playing_height)
            .width(Length::Fill);

        // -- Search bar ------------------------------------------------------
        // Accepts YouTube search queries and local file paths (auto-detected).
        // The folder icon opens a native file dialog; Cmd+O does the same.
        let search_input = text_input("Search YouTube or enter a file path...", &self.search_query)
            .id(iced::widget::Id::new("search_bar"))
            .on_input(Message::SearchQueryChanged)
            .on_submit(Message::SearchSubmit)
            .padding([8, 12])
            .style(theme::text_input_dark)
            .width(Length::Fill);

        let folder_icon = svg(svg::Handle::from_memory(icons::FOLDER_OPEN))
            .width(20)
            .height(20);
        let file_pick_btn = button(folder_icon)
            .style(theme::btn)
            .padding([5, 10])
            .on_press(Message::LoadFile);

        let search_btn = if self.searching {
            button("Searching...").style(theme::btn).padding([5, 10])
        } else {
            button("Search")
                .style(theme::btn)
                .padding([5, 10])
                .on_press(Message::SearchSubmit)
        };

        let export_icon = svg(svg::Handle::from_memory(icons::EXPORT))
            .width(20)
            .height(20);
        let export_btn: Element<'_, Message> = if self.exporting {
            let pct = (self.export_progress * 100.0) as u8;
            button(text(format!("{pct}%")).size(12))
                .style(theme::btn)
                .padding([5, 10])
                .into()
        } else {
            let b = button(export_icon).style(theme::btn).padding([5, 10]);
            if loaded {
                b.on_press(Message::ExportTrack).into()
            } else {
                b.into()
            }
        };

        let search_bar = container(
            row![search_input, file_pick_btn, search_btn, export_btn]
                .spacing(metrics.section_gap)
                .align_y(iced::alignment::Vertical::Center)
                .width(Length::Fill),
        )
        .height(metrics.search_height)
        .width(Length::Fill);

        // -- Search results / status ----------------------------------------
        let results_panel = self.build_results_panel();

        // -- Waveform canvas -------------------------------------------------
        let (dur, pos) = self
            .transport
            .as_ref()
            .map(|t| (t.duration, t.position))
            .unwrap_or((Duration::ZERO, Duration::ZERO));

        let waveform_overview: Element<'_, Message> = waveform::overview(
            self.peaks.clone(),
            waveform_palette,
            dur,
            pos,
            self.waveform_hover_norm,
            self.loop_in,
            self.loop_out,
            self.waveform_zoom,
            self.waveform_offset,
            Message::WaveformSeek,
            Message::WaveformHover,
            Message::WaveformViewChanged,
        );

        let waveform_detail: Element<'_, Message> = waveform::detail(
            self.peaks.clone(),
            self.waveform_samples.clone(),
            waveform_palette,
            dur,
            pos,
            self.waveform_hover_norm,
            self.loop_in,
            self.loop_out,
            self.waveform_zoom,
            self.waveform_offset,
            self.detected_bpm,
            self.tempo_ratio,
            self.beat_grid_offset_secs,
            self.beats_per_bar,
            self.downbeat_phase,
            self.beat_times.clone(),
            self.downbeat_times.clone(),
            self.tempo_sections.clone(),
            Message::WaveformSetLoopIn,
            Message::WaveformSetLoopOut,
            Message::WaveformHover,
            Message::WaveformViewChanged,
            Message::ScrubStart,
            Message::ScrubMove,
            Message::ScrubEnd,
        );

        // -- Overview info ---------------------------------------------------
        let hover_str = self
            .waveform_hover
            .map(fmt_duration_ms)
            .unwrap_or_else(|| "--:--.--".into());
        let playback_label =
            fmt_playback_label(self.transport.as_ref(), self.playback_time_display);
        let waveform_overview_row = container(
            row![
                button(
                    text(playback_label)
                        .font(Font::MONOSPACE)
                        .size(13)
                        .style(theme::text_dim),
                )
                .style(theme::btn_ghost)
                .padding([1, 2])
                .on_press(Message::TogglePlaybackTimeDisplay)
                .width(122),
                waveform_overview,
                text(hover_str)
                    .font(Font::MONOSPACE)
                    .size(13)
                    .style(theme::text_dim)
                    .width(72),
            ]
            .spacing((metrics.waveform_gap * 0.5).max(2.0))
            .align_y(iced::alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .center_y(Length::Shrink);

        // -- Transport controls (centred) ------------------------------------
        let is_playing = self
            .transport
            .as_ref()
            .map_or(false, |t| t.state == PlaybackState::Playing);
        let icon_pause = svg(svg::Handle::from_memory(icons::PAUSE))
            .width(20)
            .height(20);
        let icon_play = svg(svg::Handle::from_memory(icons::PLAY))
            .width(20)
            .height(20);
        let play_pause: Element<'_, Message> = if is_playing {
            button(icon_pause)
                .padding(8)
                .style(theme::btn_primary_tinted(accent_palette))
                .on_press(Message::Pause)
                .into()
        } else if loaded {
            button(icon_play)
                .padding(8)
                .style(theme::btn_primary_tinted(accent_palette))
                .on_press(Message::Play)
                .into()
        } else {
            button(
                svg(svg::Handle::from_memory(icons::PLAY))
                    .width(20)
                    .height(20),
            )
            .padding(8)
            .style(theme::btn_primary_tinted(accent_palette))
            .into()
        };
        let icon_stop = svg(svg::Handle::from_memory(icons::STOP))
            .width(20)
            .height(20);
        let stop_btn: Element<'_, Message> = if loaded {
            button(icon_stop)
                .padding(8)
                .style(theme::btn)
                .on_press(Message::Stop)
                .into()
        } else {
            button(
                svg(svg::Handle::from_memory(icons::STOP))
                    .width(20)
                    .height(20),
            )
            .padding(8)
            .style(theme::btn)
            .into()
        };
        let transport = container(
            row![stop_btn, play_pause]
                .spacing(metrics.section_gap)
                .align_y(iced::alignment::Vertical::Center),
        )
        .height(metrics.transport_height)
        .center_x(Length::Fill);

        // -- Pitch panel -----------------------------------------------------
        let auto_shift_label = match (self.source_key, self.target_key) {
            (Some(src), Some(tgt)) => format!("Auto: {:+} st", semitone_distance(&src, &tgt)),
            _ => "Auto: --".into(),
        };
        let shift_label = if self.semitone_shift == 0 {
            "0 st".into()
        } else {
            format!("{:+} st", self.semitone_shift)
        };
        // Spotify button: show only when credentials are configured and a track is loaded.
        let spotify_btn: Option<Element<'_, Message>> =
            if self.spotify_creds.is_some() && self.current_path.is_some() {
                let label = if self.spotify_loading {
                    "..."
                } else {
                    "Spotify"
                };
                let btn = button(text(label).size(12))
                    .style(theme::btn)
                    .padding([4, 8]);
                let btn = if self.spotify_loading {
                    btn
                } else {
                    btn.on_press(Message::SpotifySearch)
                };
                Some(btn.into())
            } else {
                None
            };
        let source_hint: Option<Element<'_, Message>> = if self.source_key_from_spotify {
            Some(text("via Spotify").size(10).style(theme::text_dim).into())
        } else {
            None
        };
        let mut pitch_header = row![
            text("PITCH")
                .size(10)
                .style(theme::text_dim)
                .width(Length::Fill),
        ];
        if let Some(btn) = spotify_btn {
            pitch_header = pitch_header.push(btn);
        }
        let mut source_row = row![
            text("Source").size(12).style(theme::text_dim).width(48),
            pick_list(
                ALL_KEYS,
                self.source_key.map(|k| k.root),
                Message::SetSourceRoot
            )
            .style(theme::pick_list_dark)
            .menu_style(theme::pick_list_menu)
            .width(58),
            pick_list(
                ALL_SCALES,
                self.source_key.map(|k| k.scale),
                Message::SetSourceScale,
            )
            .style(theme::pick_list_dark)
            .menu_style(theme::pick_list_menu)
            .width(68),
        ]
        .spacing(4);
        if let Some(hint) = source_hint {
            source_row = source_row.push(hint);
        }
        let pitch_panel = container(
            column![
                pitch_header,
                source_row,
                row![
                    text("Target").size(12).style(theme::text_dim).width(48),
                    pick_list(
                        ALL_KEYS,
                        self.target_key.map(|k| k.root),
                        Message::SetTargetRoot
                    )
                    .style(theme::pick_list_dark)
                    .menu_style(theme::pick_list_menu)
                    .width(58),
                    pick_list(
                        ALL_SCALES,
                        self.target_key.map(|k| k.scale),
                        Message::SetTargetScale,
                    )
                    .style(theme::pick_list_dark)
                    .menu_style(theme::pick_list_menu)
                    .width(68),
                ]
                .spacing(4),
                text(auto_shift_label).size(12).style(theme::text_dim),
                row![
                    text("Fine").size(12).style(theme::text_dim).width(36),
                    slider(-12..=12, self.semitone_shift, {
                        if loaded {
                            Message::SetSemitoneShift
                        } else {
                            |_| Message::Noop
                        }
                    })
                    .style(theme::slider_accent_tinted(accent_palette))
                    .width(Length::Fill),
                    text(shift_label).font(Font::MONOSPACE).size(12).width(42),
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
            ]
            .spacing(8),
        )
        .style(theme::card)
        .padding(12)
        .width(Length::FillPortion(1))
        .height(metrics.controls_height);

        // -- Tempo panel -----------------------------------------------------
        let detected_label = match (self.detecting_bpm, self.detected_bpm) {
            (true, _) => "Detecting...".into(),
            (false, Some(bpm)) if self.bpm_from_spotify => format!("{bpm:.1} BPM (Spotify)"),
            (false, Some(_)) if self.tempo_sections.len() > 1 => {
                // Show all section BPMs separated by " / ".
                let all: Vec<String> = self.tempo_sections.iter()
                    .map(|s| format!("{:.1}", s.bpm))
                    .collect();
                format!("{} BPM", all.join(" / "))
            }
            (false, Some(bpm)) => format!("{bpm:.1} BPM"),
            (false, None) => "-- BPM".into(),
        };
        let backend_label = if self.python_deps_installing {
            Some("Installing Beat This!...")
        } else {
            match self.rhythm_backend {
                Some(RhythmBackend::BeatThis) => Some("Backend: Beat This!"),
                Some(RhythmBackend::BeatNet) => Some("Backend: BeatNet"),
                Some(RhythmBackend::Native) if self.python_rhythm_available => {
                    Some("Backend: Native fallback")
                }
                Some(RhythmBackend::Native) => Some("Backend: Native"),
                None if self.python_rhythm_available => Some("Backend: Python auto"),
                None => None,
            }
        };
        let eff_bpm = self.effective_source_bpm();
        let currently_label = eff_bpm.map(|src| {
            let playing_bpm = (src * self.tempo_ratio * 10.0).round() / 10.0;
            format!("Playing: {playing_bpm:.1} BPM")
        });
        let tempo_pct = (self.tempo_ratio * 100.0).round() as u32;
        let derived_ratio_label = match (eff_bpm, self.target_bpm) {
            (Some(src), Some(tgt)) if src > 0.0 => {
                format!("{:.2}x", (tgt / src).clamp(0.25, 2.0))
            }
            _ => String::new(),
        };
        let currently_text = currently_label.unwrap_or_default();
        let info_row = row![
            text(currently_text)
                .size(12)
                .style(theme::text_dim)
                .width(Length::Fill),
            text(backend_label.unwrap_or(""))
                .size(11)
                .style(theme::text_dim)
        ]
        .align_y(iced::alignment::Vertical::Center);
        let detect_adjust_row = row![
            text("Detect").size(12).style(theme::text_dim).width(48),
            button(text("x0.5").size(11))
                .style(theme::btn)
                .padding([4, 8])
                .on_press_maybe(self.detected_bpm.map(|_| Message::AdjustDetectedTempo(0.5))),
            button(text("x2").size(11))
                .style(theme::btn)
                .padding([4, 8])
                .on_press_maybe(self.detected_bpm.map(|_| Message::AdjustDetectedTempo(2.0))),
            {
                let b = button(text("Re-detect").size(11))
                    .style(theme::btn)
                    .padding([4, 8]);
                if loaded && !self.detecting_bpm {
                    b.on_press(Message::ShowRedetectModal)
                } else {
                    b
                }
            },
        ]
        .spacing(6)
        .align_y(iced::alignment::Vertical::Center);
        let tempo_panel = container(
            column![
                row![
                    text("TEMPO")
                        .size(10)
                        .style(theme::text_dim)
                        .width(Length::Fill),
                    text(detected_label)
                        .font(Font::MONOSPACE)
                        .size(13)
                        .width(Length::Shrink),
                    {
                        let b = button("Tap").style(theme::btn).padding([5, 10]);
                        if loaded {
                            b.on_press(Message::TapTempo)
                        } else {
                            b
                        }
                    },
                ]
                .spacing(8)
                .align_y(iced::alignment::Vertical::Center),
                row![
                    text("Target").size(12).style(theme::text_dim).width(48),
                    {
                        let inp = text_input("--", &self.target_bpm_str)
                            .style(theme::text_input_dark)
                            .width(60);
                        if loaded {
                            inp.on_input(Message::TargetBpmChanged)
                        } else {
                            inp
                        }
                    },
                    text("BPM").size(12).style(theme::text_dim),
                    text(derived_ratio_label)
                        .font(Font::MONOSPACE)
                        .size(12)
                        .width(Length::Fill),
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
                info_row,
                detect_adjust_row,
                row![
                    slider(0.25..=2.0, self.tempo_ratio, {
                        if loaded {
                            Message::SetTempoRatio
                        } else {
                            |_| Message::Noop
                        }
                    })
                    .step(0.01)
                    .style(theme::slider_accent_tinted(accent_palette))
                    .width(Length::Fill),
                    text(format!("{tempo_pct}%"))
                        .font(Font::MONOSPACE)
                        .size(12)
                        .width(42),
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
            ]
            .spacing(8),
        )
        .style(theme::card)
        .padding(12)
        .width(Length::FillPortion(1))
        .height(metrics.controls_height);

        // -- Loop panel ------------------------------------------------------
        let loop_in_str = fmt_loop_time(self.loop_in);
        let loop_out_str = fmt_loop_time(self.loop_out);
        let loop_toggle_style = if self.loop_enabled {
            theme::btn_active
        } else {
            theme::btn
        };
        let loop_panel = container(
            column![
                text("LOOP").size(10).style(theme::text_dim),
                row![
                    {
                        let b = button(if self.loop_enabled { "ON" } else { "OFF" })
                            .style(loop_toggle_style)
                            .padding([5, 10]);
                        if loaded {
                            b.on_press(Message::ToggleLoop)
                        } else {
                            b
                        }
                    },
                    {
                        let b = button("Clear").style(theme::btn).padding([5, 10]);
                        if loaded {
                            b.on_press(Message::ClearLoop)
                        } else {
                            b
                        }
                    },
                ]
                .spacing(4),
                row![
                    {
                        let b = button("In").style(theme::btn).padding([5, 10]);
                        if loaded {
                            b.on_press(Message::SetLoopIn)
                        } else {
                            b
                        }
                    },
                    text(loop_in_str)
                        .font(Font::MONOSPACE)
                        .size(12)
                        .style(theme::text_dim)
                        .width(88),
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
                row![
                    {
                        let b = button("Out").style(theme::btn).padding([5, 10]);
                        if loaded {
                            b.on_press(Message::SetLoopOut)
                        } else {
                            b
                        }
                    },
                    text(loop_out_str)
                        .font(Font::MONOSPACE)
                        .size(12)
                        .style(theme::text_dim)
                        .width(88),
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
                row![
                    text("Delay").size(12).style(theme::text_dim).width(40),
                    slider(0u32..=5000u32, self.loop_delay_ms, {
                        if loaded {
                            Message::SetLoopDelay
                        } else {
                            |_| Message::Noop
                        }
                    })
                    .step(100u32)
                    .style(theme::slider_accent_tinted(accent_palette))
                    .width(Length::Fill),
                    text(format!("{} ms", self.loop_delay_ms))
                        .font(Font::MONOSPACE)
                        .size(12)
                        .width(52),
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
            ]
            .spacing(8),
        )
        .style(theme::card)
        .padding(12)
        .width(Length::FillPortion(1))
        .height(metrics.controls_height);

        // -- Metronome panel -------------------------------------------------
        let count_toggle_style = if self.count_in_enabled {
            theme::btn_active
        } else {
            theme::btn
        };
        let loop_count_toggle_style = if self.count_in_on_loop {
            theme::btn_active
        } else {
            theme::btn
        };
        let metronome_toggle_style = if self.metronome_enabled {
            theme::btn_active
        } else {
            theme::btn
        };
        let metronome_panel = container(
            column![
                text("METRONOME").size(10).style(theme::text_dim),
                row![
                    text("Playback").size(12).style(theme::text_dim).width(56),
                    {
                        let b = button(if self.metronome_enabled { "ON" } else { "OFF" })
                            .style(metronome_toggle_style)
                            .padding([5, 10]);
                        if loaded {
                            b.on_press(Message::ToggleMetronome)
                        } else {
                            b
                        }
                    },
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
                row![
                    text("Count-in").size(12).style(theme::text_dim).width(56),
                    {
                        let b = button(if self.count_in_enabled { "ON" } else { "OFF" })
                            .style(count_toggle_style)
                            .padding([5, 10]);
                        if loaded {
                            b.on_press(Message::ToggleCountIn)
                        } else {
                            b
                        }
                    },
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
                row![text("On loop").size(12).style(theme::text_dim).width(56), {
                    let b = button(if self.count_in_on_loop { "ON" } else { "OFF" })
                        .style(loop_count_toggle_style)
                        .padding([5, 10]);
                    if loaded && self.loop_enabled {
                        b.on_press(Message::ToggleCountInOnLoop)
                    } else {
                        b
                    }
                },]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
                row![
                    text("Bars").size(12).style(theme::text_dim).width(36),
                    slider(1u8..=8u8, self.count_in_bars, {
                        if loaded {
                            Message::SetCountInBars
                        } else {
                            |_| Message::Noop
                        }
                    })
                    .style(theme::slider_accent_tinted(accent_palette))
                    .width(Length::Fill),
                    text(format!("{}", self.count_in_bars))
                        .font(Font::MONOSPACE)
                        .size(12)
                        .width(20),
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center),
            ]
            .spacing(8),
        )
        .style(theme::card)
        .padding(12)
        .width(Length::FillPortion(1))
        .height(metrics.controls_height);

        let controls = if size.width < CONTROL_PANEL_BREAKPOINT {
            column![
                row![pitch_panel, tempo_panel]
                    .spacing(metrics.section_gap)
                    .width(Length::Fill),
                row![loop_panel, metronome_panel]
                    .spacing(metrics.section_gap)
                    .width(Length::Fill),
            ]
            .spacing(metrics.section_gap)
            .width(Length::Fill)
        } else {
            column![
                row![pitch_panel, tempo_panel, loop_panel, metronome_panel]
                    .spacing(metrics.section_gap)
                    .width(Length::Fill)
            ]
            .width(Length::Fill)
        };

        // -- Stems panel (only shown when demucs is available or stems exist) -
        let stems_panel: Option<Element<'_, Message>> = self.build_stems_panel();

        let waveform_section = container(
            column![
                container(waveform_detail)
                    .width(Length::Fill)
                    .height(Length::Fill),
                waveform_overview_row,
            ]
            .spacing(metrics.waveform_gap)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::FillPortion(3));

        let mut main_col = column![top_bar, waveform_section, transport, controls,]
            .spacing(metrics.section_gap)
            .width(Length::Fill)
            .height(Length::Fill);
        if let Some(panel) = stems_panel {
            main_col = main_col.push(panel);
        }

        let body = container(main_col)
            .padding(iced::Padding {
                top: metrics.section_gap,
                right: metrics.side_padding,
                bottom: metrics.bottom_padding,
                left: metrics.side_padding,
            })
            .width(Length::Fill)
            .height(Length::FillPortion(1));

        let pinned_search = container(search_bar)
            .padding(iced::Padding {
                top: metrics.top_padding,
                right: metrics.side_padding,
                bottom: 0.0,
                left: metrics.side_padding,
            })
            .width(Length::Fill);

        let main_layout: Element<'_, Message> = column![pinned_search, body]
            .spacing(metrics.section_gap)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        if let Some(results_panel) = results_panel {
            let results_overlay: Element<'_, Message> = container(results_panel)
                .padding(iced::Padding {
                    top: metrics.top_padding + metrics.search_height + metrics.section_gap,
                    right: metrics.side_padding,
                    bottom: 0.0,
                    left: metrics.side_padding,
                })
                .width(Length::Fill)
                .height(Length::Shrink)
                .align_x(iced::alignment::Horizontal::Left)
                .align_y(iced::alignment::Vertical::Top)
                .into();

            iced::widget::stack([main_layout, results_overlay]).into()
        } else {
            main_layout
        }
    }

    // ---------------------------------------------------------------------------
    // View helpers
    // ---------------------------------------------------------------------------

    /// Build the optional stems panel. Returns None when demucs is unavailable
    /// and no stems have been loaded.
    fn build_stems_panel(&self) -> Option<Element<'_, Message>> {
        // Show the panel if demucs is available OR stems are already loaded.
        if !self.demucs_available && self.stems_paths.is_none() {
            return None;
        }

        // Header row: label + action button.
        let action: Element<'_, Message> = if self.separating {
            let pct = (self.separation_progress * 100.0) as u8;
            text(format!("Separating... {pct}%"))
                .size(11)
                .style(theme::text_dim)
                .into()
        } else if self.stems_active {
            button(text("Original").size(12))
                .style(theme::btn)
                .padding([4, 8])
                .on_press(Message::StemSwitchToOriginal)
                .into()
        } else if self.demucs_available && self.current_path.is_some() {
            let label = if self.stems_paths.is_some() {
                "Activate"
            } else {
                "Separate"
            };
            button(text(label).size(12))
                .style(theme::btn)
                .padding([4, 8])
                .on_press(Message::SeparateTrack)
                .into()
        } else {
            text("").size(12).into()
        };

        let mut header = row![
            text("STEMS")
                .size(10)
                .style(theme::text_dim)
                .width(Length::Fill),
        ];
        header = header.push(action);

        if !self.stems_active {
            // Just show the header when stems aren't playing yet.
            return Some(
                container(column![header].spacing(8))
                    .style(theme::card)
                    .padding(12)
                    .width(Length::Fill)
                    .into(),
            );
        }

        // Build per-stem rows.
        let stem_rows: Vec<Element<'_, Message>> = Stem::ALL
            .iter()
            .enumerate()
            .map(|(i, stem)| {
                let muted = self.stem_muted[i];
                let soloed = self.stem_solo == Some(i);
                let vol = self.stem_volumes[i];

                let mute_style = if muted { theme::btn } else { theme::btn_active };
                let solo_style = if soloed {
                    theme::btn_active
                } else {
                    theme::btn
                };

                let mute_btn = button(text(stem.label()).size(12))
                    .style(mute_style)
                    .padding([4, 8])
                    .on_press(Message::StemToggleMute(i));

                let solo_btn = button(text("S").size(12))
                    .style(solo_style)
                    .padding([4, 8])
                    .on_press(Message::StemSolo(i));

                let vol_pct = format!("{:.0}%", vol * 100.0);

                row![
                    mute_btn,
                    solo_btn,
                    slider(0.0..=1.0, vol, move |v| Message::StemVolumeChanged {
                        idx: i,
                        vol: v
                    })
                    .step(0.01)
                    .style(theme::slider_accent_tinted(self.accent_palette))
                    .width(Length::Fill),
                    text(vol_pct).font(Font::MONOSPACE).size(12).width(38),
                ]
                .spacing(4)
                .align_y(iced::alignment::Vertical::Center)
                .into()
            })
            .collect();

        Some(
            container(
                column(
                    std::iter::once(header.into())
                        .chain(stem_rows)
                        .collect::<Vec<_>>(),
                )
                .spacing(6),
            )
            .style(theme::card)
            .padding(12)
            .width(Length::Fill)
            .into(),
        )
    }

    fn build_results_panel(&self) -> Option<Element<'_, Message>> {
        if let Some(ref err) = self.search_error {
            return Some(
                container(
                    text(format!("Search error: {err}"))
                        .style(theme::text_error)
                        .size(12),
                )
                .style(theme::card)
                .padding(10)
                .width(Length::Fill)
                .into(),
            );
        }
        if let Some(ref err) = self.download_error {
            return Some(
                container(
                    text(format!("Download error: {err}"))
                        .style(theme::text_error)
                        .size(12),
                )
                .style(theme::card)
                .padding(10)
                .width(Length::Fill)
                .into(),
            );
        }
        if self.searching {
            return Some(
                container(text("Searching...").size(12).style(theme::text_dim))
                    .style(theme::card)
                    .padding(10)
                    .width(Length::Fill)
                    .into(),
            );
        }
        if self.search_results.is_empty() {
            return None;
        }

        let items: Vec<Element<'_, Message>> = self
            .search_results
            .iter()
            .map(|r| self.build_result_row(r))
            .collect();

        Some(
            container(
                scrollable(column(items).spacing(2).width(Length::Fill))
                    .height(Length::Fixed(180.0))
                    .width(Length::Fill),
            )
            .style(theme::card)
            .padding(8)
            .width(Length::Fill)
            .into(),
        )
    }

    fn build_result_row<'a>(&self, r: &'a SearchResult) -> Element<'a, Message> {
        let is_downloading = self.downloading.as_deref() == Some(&r.id);
        let btn = if is_downloading {
            button("Downloading...").style(theme::btn).padding([5, 10])
        } else if self.downloading.is_some() {
            button("Load").style(theme::btn).padding([5, 10])
        } else {
            button("Load")
                .style(theme::btn)
                .padding([5, 10])
                .on_press(Message::DownloadStart(r.id.clone()))
        };

        container(
            row![
                column![
                    text(r.title.as_str()).size(13),
                    text(format!("{} -- {}", r.channel, r.fmt_duration()))
                        .size(11)
                        .style(theme::text_dim)
                        .width(Length::Fill),
                ]
                .spacing(2)
                .width(Length::Fill),
                btn,
            ]
            .spacing(8)
            .align_y(iced::alignment::Vertical::Center)
            .padding(6),
        )
        .style(|_theme: &iced::Theme| iced::widget::container::Style {
            border: iced::Border {
                color: Color {
                    a: 0.25,
                    ..theme::BORDER
                },
                width: 0.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
    }

    fn build_help_overlay(&self) -> Element<'_, Message> {
        const SHORTCUTS: &[(&str, &str)] = &[
            ("Space", "Play / Pause"),
            ("Escape", "Stop"),
            ("Left / Right", "Seek -/+ 5 sec"),
            ("Shift + Left / Right", "Seek -/+ 1 sec"),
            ("[", "Set loop in point"),
            ("]", "Set loop out point"),
            ("L", "Toggle loop on/off"),
            ("Up / Down", "Tempo +/- 5%"),
            ("Shift + Up / Down", "Pitch +/- 1 semitone"),
            ("Cmd+O / Ctrl+O", "Open file"),
            ("/ or Cmd+K", "Focus search bar"),
            ("?", "Show/hide this help"),
        ];

        let rows: Vec<Element<'_, Message>> = SHORTCUTS
            .iter()
            .map(|(key, action)| {
                row![
                    text(*key)
                        .font(Font::MONOSPACE)
                        .size(12)
                        .style(theme::text_dim)
                        .width(200),
                    text(*action).size(12),
                ]
                .spacing(8)
                .into()
            })
            .collect();

        let card: Element<'_, Message> = container(
            column![
                text("Keyboard Shortcuts").size(15),
                column(rows).spacing(5),
                text("Press ? or Escape to close")
                    .size(10)
                    .style(theme::text_dim),
            ]
            .spacing(14),
        )
        .style(theme::card)
        .padding(20)
        .width(Length::Fixed(440.0))
        .into();

        container(card)
            .style(|_theme: &iced::Theme| iced::widget::container::Style {
                background: Some(iced::Background::Color(Color {
                    r: 0.04,
                    g: 0.04,
                    b: 0.08,
                    a: 0.88,
                })),
                ..Default::default()
            })
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into()
    }

    fn build_python_install_modal(&self) -> Element<'_, Message> {
        let card_body: Element<'_, Message> = if self.python_deps_installing {
            // Phase 2: in progress -- show live log.
            let log_rows: Vec<Element<'_, Message>> = self
                .python_install_log_snapshot
                .iter()
                .map(|line| {
                    text(line.as_str())
                        .font(Font::MONOSPACE)
                        .size(10)
                        .style(theme::text_dim)
                        .into()
                })
                .collect();
            let log_col = if log_rows.is_empty() {
                column![text("Starting...").size(10).style(theme::text_dim)]
            } else {
                column(log_rows)
            }
            .spacing(2);
            column![
                text("Installing Beat Analysis Libraries").size(15),
                scrollable(
                    container(log_col).padding([6, 10]).width(Length::Fill)
                )
                .height(Length::Fixed(180.0)),
            ]
            .spacing(12)
            .into()
        } else if let Some(success) = self.python_install_result {
            // Phase 3: done.
            let status_msg = if success {
                text("Libraries installed successfully. Reload a track to use them.")
                    .size(12)
                    .style(|_: &iced::Theme| iced::widget::text::Style {
                        color: Some(Color { r: 0.4, g: 0.85, b: 0.4, a: 1.0 }),
                    })
            } else {
                text("Installation failed. Beat detection will use the native fallback.")
                    .size(12)
                    .style(|_: &iced::Theme| iced::widget::text::Style {
                        color: Some(Color { r: 0.9, g: 0.4, b: 0.4, a: 1.0 }),
                    })
            };
            let log_rows: Vec<Element<'_, Message>> = self
                .python_install_log_snapshot
                .iter()
                .map(|line| {
                    text(line.as_str())
                        .font(Font::MONOSPACE)
                        .size(10)
                        .style(theme::text_dim)
                        .into()
                })
                .collect();
            column![
                text("Beat Analysis Libraries").size(15),
                status_msg,
                scrollable(
                    container(column(log_rows).spacing(2))
                        .padding([6, 10])
                        .width(Length::Fill)
                )
                .height(Length::Fixed(140.0)),
                button(text("Close").size(13))
                    .on_press(Message::PythonInstallClosed)
                    .style(button::secondary),
            ]
            .spacing(12)
            .into()
        } else {
            // Phase 1: pre-install -- confirm and options.
            let beat_this_ready = self.python_package_status
                .iter().any(|(n, ok)| n == "beat-this" && *ok);

            let status_row = row![
                text(if beat_this_ready { "Beat This! is already installed." }
                     else { "Beat This! is not installed." })
                    .size(12)
                    .style(move |_: &iced::Theme| iced::widget::text::Style {
                        color: Some(if beat_this_ready {
                            Color { r: 0.35, g: 0.85, b: 0.35, a: 1.0 }
                        } else {
                            Color { r: 0.85, g: 0.35, b: 0.35, a: 1.0 }
                        }),
                    }),
            ]
            .align_y(iced::Alignment::Center);

            let madmom_row = checkbox(self.install_madmom)
                .label("Include madmom (optional, enables DBN post-processing)")
                .on_toggle(Message::ToggleMadmomInstall)
                .size(12)
                .text_size(12);

            column![
                text("Beat Analysis Libraries").size(15),
                text("Installs Beat This! for neural beat and tempo detection.")
                    .size(12)
                    .style(theme::text_dim),
                status_row,
                madmom_row,
                text("uv will create an isolated Python 3.12 environment in scripts/.venv.")
                    .size(10)
                    .style(theme::text_dim),
                row![
                    button(text("Install").size(13))
                        .on_press(Message::PythonInstallConfirmed)
                        .style(button::primary),
                    button(text("Skip").size(13))
                        .on_press(Message::PythonInstallDismissed)
                        .style(button::secondary),
                ]
                .spacing(8),
            ]
            .spacing(10)
            .into()
        };

        let card: Element<'_, Message> = container(card_body)
            .style(theme::card)
            .padding(20)
            .width(Length::Fixed(440.0))
            .into();

        opaque(
            container(card)
                .style(|_theme: &iced::Theme| iced::widget::container::Style {
                    background: Some(iced::Background::Color(Color {
                        r: 0.04,
                        g: 0.04,
                        b: 0.08,
                        a: 0.88,
                    })),
                    ..Default::default()
                })
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
    }

    fn build_redetect_modal(&self) -> Element<'_, Message> {
        let beat_this_ok = self.python_rhythm_available
            || self.redetect_package_cache.iter().any(|(n, ok)| n == "beat-this" && *ok);
        let sel = Some(self.preferred_backend);

        let beat_this_radio: Element<'_, Message> = if beat_this_ok {
            column![
                radio("Beat This!", AnalysisBackend::BeatThis, sel, Message::SetPreferredBackend)
                    .size(14).text_size(13).spacing(8),
                text("Neural beat tracker (uses madmom for DBN when available)")
                    .size(10).style(theme::text_dim),
            ]
            .spacing(2)
            .into()
        } else {
            column![
                radio("Beat This!", AnalysisBackend::BeatThis, sel, Message::SetPreferredBackend)
                    .size(14).text_size(13).spacing(8),
                text("Not installed -- run Install from the tempo panel")
                    .size(10).style(theme::text_dim),
            ]
            .spacing(2)
            .into()
        };

        let card_body: Element<'_, Message> = column![
            text("Beat Detection Backend").size(15),
            text("Selection is saved as your default.")
                .size(11)
                .style(theme::text_dim),
            beat_this_radio,
            column![
                radio("Native  (Rust)", AnalysisBackend::Native, sel, Message::SetPreferredBackend)
                    .size(14).text_size(13).spacing(8),
                text("Fast built-in fallback, no Python required")
                    .size(10).style(theme::text_dim),
            ]
            .spacing(2),
            row![
                button(text("Re-detect").size(13))
                    .style(button::primary)
                    .padding([6, 14])
                    .on_press(Message::RedetectWithPreferred),
                button(text("Cancel").size(13))
                    .style(button::secondary)
                    .padding([6, 14])
                    .on_press(Message::DismissRedetectModal),
            ]
            .spacing(8),
        ]
        .spacing(12)
        .into();

        let card: Element<'_, Message> = container(card_body)
            .style(theme::card)
            .padding(20)
            .width(Length::Fixed(320.0))
            .into();

        opaque(
            container(card)
                .style(|_theme: &iced::Theme| iced::widget::container::Style {
                    background: Some(iced::Background::Color(Color {
                        r: 0.04,
                        g: 0.04,
                        b: 0.08,
                        a: 0.88,
                    })),
                    ..Default::default()
                })
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

struct LayoutMetrics {
    section_gap: f32,
    waveform_gap: f32,
    side_padding: f32,
    bottom_padding: f32,
    top_padding: f32,
    search_height: f32,
    now_playing_height: f32,
    transport_height: f32,
    controls_height: f32,
}

impl LayoutMetrics {
    fn from_window(size: Size) -> Self {
        let compactness = ((size.height - 500.0) / 200.0).clamp(0.0, 1.0);
        let section_gap = lerp(8.0, 12.0, compactness);
        let side_padding = lerp(12.0, 16.0, compactness);
        let bottom_padding = side_padding;
        let top_padding = if cfg!(target_os = "macos") {
            lerp(36.0, 44.0, compactness)
        } else {
            side_padding
        };

        Self {
            section_gap,
            waveform_gap: section_gap * 0.5,
            side_padding,
            bottom_padding,
            top_padding,
            search_height: SEARCH_HEIGHT,
            now_playing_height: lerp(MIN_NOW_PLAYING_HEIGHT, MAX_NOW_PLAYING_HEIGHT, compactness),
            transport_height: lerp(MIN_TRANSPORT_HEIGHT, MAX_TRANSPORT_HEIGHT, compactness),
            controls_height: lerp(MIN_CONTROLS_HEIGHT, MAX_CONTROLS_HEIGHT, compactness),
        }
    }
}

fn accent_palette_from_core(colors: AccentColors) -> theme::AccentPalette {
    theme::AccentPalette {
        primary: rgb8(colors.primary),
        secondary: rgb8(colors.secondary),
        background: rgb8(colors.background),
    }
}

fn rgb8(rgb: [u8; 3]) -> Color {
    Color::from_rgb8(rgb[0], rgb[1], rgb[2])
}

fn mix_accent_palette(
    from: theme::AccentPalette,
    to: theme::AccentPalette,
    t: f32,
) -> theme::AccentPalette {
    theme::AccentPalette {
        primary: theme::mix(from.primary, to.primary, t),
        secondary: theme::mix(from.secondary, to.secondary, t),
        background: theme::mix(from.background, to.background, t),
    }
}

fn fmt_playback_label(transport: Option<&TransportStatus>, display: PlaybackTimeDisplay) -> String {
    match transport {
        None => "00:00 /  00:00".into(),
        Some(t) => {
            let p = t.position.as_secs();
            let d = t.duration.as_secs();
            let rhs = match display {
                PlaybackTimeDisplay::Total => fmt_signed_clock_secs(d, false),
                PlaybackTimeDisplay::Remaining => {
                    let remaining = d.saturating_sub(p);
                    fmt_signed_clock_secs(remaining, true)
                }
            };
            format!("{} / {rhs}", fmt_clock_secs(p))
        }
    }
}

fn fmt_loop_time(t: Option<Duration>) -> String {
    match t {
        None => "00:00.000".into(),
        Some(d) => fmt_clock_millis(d.as_millis()),
    }
}

/// Detect the best available Python package manager on this system.
/// Returns a short identifier such as `"uv"`, `"pip3"`, or `"pip"`.
/// Detect the best available Python package manager to show in the install modal.
/// Returns a short label like `"uv"` or `"pip3"` for display purposes only;
/// the actual install tries every strategy automatically.
fn detect_python_installer() -> Option<String> {
    use std::process::Command;

    let home = std::env::var("HOME").unwrap_or_default();
    // Check uv in common install locations in addition to PATH.
    let uv_paths = [
        "uv".to_string(),
        format!("{home}/.cargo/bin/uv"),
        format!("{home}/.local/bin/uv"),
        "/opt/homebrew/bin/uv".to_string(),
        "/usr/local/bin/uv".to_string(),
    ];
    for path in &uv_paths {
        let ok = Command::new(path)
            .args(["pip", "--version"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Some("uv".to_string());
        }
    }

    // Any pip variant available?
    for cmd in ["pip3", "pip", "python3", "python"] {
        let args: &[&str] = if cmd.starts_with("python") {
            &["-m", "pip", "--version"]
        } else {
            &["--version"]
        };
        let ok = Command::new(cmd)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Some(cmd.to_string());
        }
    }
    None
}


/// Sync the scripts subproject venv using `uv sync`.
/// All dependencies are declared in `scripts/pyproject.toml`, including
/// `[tool.uv.extra-build-dependencies]` for madmom's undeclared Cython requirement.
fn install_python_rhythm_deps(log: Arc<Mutex<Vec<String>>>, install_madmom: bool) -> bool {
    use std::process::Command;

    let push = |msg: &str| {
        info!("{}", msg);
        if let Ok(mut l) = log.lock() {
            l.push(msg.to_string());
        }
    };
    let push_err = |prefix: &str, err: &str| {
        let trimmed = err.trim();
        if trimmed.is_empty() { return; }
        for line in trimmed.lines().filter(|l| !l.trim().is_empty()).rev().take(6).collect::<Vec<_>>().into_iter().rev() {
            push(&format!("  {prefix}: {line}"));
        }
    };

    let home = std::env::var("HOME").unwrap_or_default();
    let project_dir = scripts_project_dir();
    let project_str = project_dir.to_string_lossy().to_string();

    let run_in = |cmd: &str, args: &[&str], dir: &str| -> (bool, String) {
        match Command::new(cmd).args(args).current_dir(dir).output() {
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).to_string();
                let stdout = String::from_utf8_lossy(&out.stdout).to_string();
                (out.status.success(), format!("{stdout}{stderr}"))
            }
            Err(e) => (false, e.to_string()),
        }
    };

    let uv_candidates = [
        "uv".to_string(),
        format!("{home}/.cargo/bin/uv"),
        format!("{home}/.local/bin/uv"),
        "/opt/homebrew/bin/uv".to_string(),
        "/usr/local/bin/uv".to_string(),
    ];
    let uv_exe = uv_candidates.iter().find_map(|uv| {
        Command::new(uv).arg("--version")
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
            .status().ok().filter(|s| s.success()).map(|_| uv.clone())
    });

    let Some(ref uv) = uv_exe else {
        push("uv not found. Install uv from https://docs.astral.sh/uv/getting-started/installation/");
        push(&format!("Then run: uv sync --project {project_str}"));
        return false;
    };
    push(&format!("Found uv: {uv}"));
    push(&format!("Syncing scripts/pyproject.toml in {project_str}..."));

    // --preview-features suppresses the experimental warning for extra-build-dependencies.
    let mut sync_args = vec!["sync", "--preview-features", "extra-build-dependencies"];
    if install_madmom {
        sync_args.extend_from_slice(&["--extra", "madmom"]);
    }
    let (ok, out) = run_in(uv, &sync_args, &project_str);
    // Always show sync output so the user can see what happened.
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        push(line);
    }
    if !ok {
        push_err("uv sync failed", &out);
        push(&format!("Try manually: cd {project_str} && uv sync"));
        return false;
    }

    let available = is_python_rhythm_available();
    push(if available {
        "Done! Beat analysis backend is ready."
    } else {
        "uv sync succeeded but backend check failed. Check scripts/.venv/bin/python3."
    });
    available
}

/// Format a duration as `M:SS.cc` for the waveform hover tooltip.
fn fmt_duration_ms(d: Duration) -> String {
    fmt_clock_centis(d.as_millis())
}

fn fmt_clock_secs(secs: u64) -> String {
    let minutes = secs / 60;
    let seconds = secs % 60;
    format!("{minutes:02}:{seconds:02}")
}

fn fmt_signed_clock_secs(secs: u64, negative: bool) -> String {
    let sign = if negative { '-' } else { ' ' };
    format!("{sign}{}", fmt_clock_secs(secs))
}

fn fmt_clock_centis(ms: u128) -> String {
    let minutes = ms / 60000;
    let seconds = (ms % 60000) / 1000;
    let centis = (ms % 1000) / 10;
    format!("{minutes:02}:{seconds:02}.{centis:02}")
}

fn fmt_clock_millis(ms: u128) -> String {
    let minutes = ms / 60000;
    let seconds = (ms % 60000) / 1000;
    let millis = ms % 1000;
    format!("{minutes:02}:{seconds:02}.{millis:03}")
}

fn lerp(min: f32, max: f32, t: f32) -> f32 {
    min + (max - min) * t
}

// ---------------------------------------------------------------------------
// Keyboard shortcut handler
// ---------------------------------------------------------------------------

/// Map a raw key press to a Message.  Returns None to ignore the event.
///
/// Note: shortcuts fire even when a text input has focus (iced limitation).
/// Character shortcuts ([, ], L, /, ?) are generally safe since they are
/// not used during text entry in the search bar context.
fn handle_key(key: KbKey, modifiers: Modifiers) -> Option<Message> {
    // Cmd on macOS, Ctrl elsewhere.
    let cmd = if cfg!(target_os = "macos") {
        modifiers.command()
    } else {
        modifiers.control()
    };

    match key.as_ref() {
        KbKey::Named(Named::Space) => Some(Message::TogglePlayPause),
        KbKey::Named(Named::Escape) => Some(Message::KeyboardEscape),

        KbKey::Named(Named::ArrowLeft) if modifiers.shift() => Some(Message::SeekRelative(-1.0)),
        KbKey::Named(Named::ArrowLeft) => Some(Message::SeekRelative(-5.0)),
        KbKey::Named(Named::ArrowRight) if modifiers.shift() => Some(Message::SeekRelative(1.0)),
        KbKey::Named(Named::ArrowRight) => Some(Message::SeekRelative(5.0)),

        KbKey::Named(Named::ArrowUp) if modifiers.shift() => Some(Message::StepPitch(1)),
        KbKey::Named(Named::ArrowDown) if modifiers.shift() => Some(Message::StepPitch(-1)),
        KbKey::Named(Named::ArrowUp) => Some(Message::StepTempo(0.05)),
        KbKey::Named(Named::ArrowDown) => Some(Message::StepTempo(-0.05)),

        KbKey::Character("[") => Some(Message::SetLoopIn),
        KbKey::Character("]") => Some(Message::SetLoopOut),
        KbKey::Character("l") | KbKey::Character("L") => Some(Message::ToggleLoop),

        KbKey::Character("o") | KbKey::Character("O") if cmd => Some(Message::LoadFile),

        KbKey::Character("/") => Some(Message::FocusSearch),
        KbKey::Character("k") | KbKey::Character("K") if cmd => Some(Message::FocusSearch),

        KbKey::Character("?") => Some(Message::ToggleHelpOverlay),

        _ => None,
    }
}

/// Returns true if the trimmed string looks like a local file path.
/// Matches absolute paths (/..., ~/...) and strings ending with known audio extensions.
fn looks_like_local_file(s: &str) -> bool {
    let s = s.trim();
    if s.starts_with('/') || s.starts_with('~') {
        return true;
    }
    const AUDIO_EXTS: &[&str] = &["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"];
    let lower = s.to_lowercase();
    AUDIO_EXTS
        .iter()
        .any(|ext| lower.ends_with(&format!(".{ext}")))
}

/// Resolve a path string, expanding a leading `~` to the home directory.
fn expand_path(s: &str) -> PathBuf {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(s)
}

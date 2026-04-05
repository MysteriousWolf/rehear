use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::dsp::analysis::TempoSection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Playing,
    Paused,
    Stopped,
}

/// A time region for looping, inclusive of both endpoints.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopRegion {
    pub start: Duration,
    pub end: Duration,
}

/// Peak data sent once after a track is decoded.
#[derive(Debug, Clone)]
pub struct LoadedPayload {
    pub sample_rate: u32,
    pub channels: u16,
    /// Mono waveform samples, one value per audio frame in [-1, 1].
    pub waveform_samples: Arc<Vec<f32>>,
    /// Min/max pairs: one per `rehear_core::audio::decoder::PEAK_WINDOW` interleaved samples.
    pub peaks: Arc<Vec<(f32, f32)>>,
}

/// Snapshot of engine state sent to the UI at ~30 Hz.
///
/// `loaded` is `Some` exactly once -- on the message immediately following a
/// successful `LoadFile`, so the UI can pick up waveform peak data without a
/// separate channel.
#[derive(Debug, Clone)]
pub struct TransportStatus {
    pub state: PlaybackState,
    pub position: Duration,
    pub duration: Duration,
    /// Present only on the first status message after a track loads.
    pub loaded: Option<LoadedPayload>,
    /// True while the engine is mixing through stems (not the original audio).
    pub stems_active: bool,
}

/// Commands sent from the UI to the audio engine.
#[derive(Debug, Clone)]
pub enum EngineCommand {
    /// Load and decode a local audio file.
    LoadFile(PathBuf),
    Play,
    Pause,
    Stop,
    Seek(Duration),
    /// Semitone shift relative to source pitch (negative = down).
    SetPitchShift(i8),
    /// Playback speed multiplier (1.0 = original tempo).
    SetTempoRatio(f64),
    /// Set or clear the loop region.
    SetLoopRegion(Option<LoopRegion>),
    /// Silence gap inserted at the loop boundary.
    SetLoopDelay(Duration),
    /// Count-in click configuration.
    SetCountIn {
        bars: u8,
        on_loop: bool,
        bpm: f64,
        beats_per_bar: u8,
        beat_offset_secs: f64,
        downbeat_phase: u8,
        /// Tempo sections for section-aware constant-BPM metronome generation.
        /// Empty = single constant BPM throughout.
        tempo_sections: Arc<Vec<TempoSection>>,
        /// Explicit beat times from the beat tracker (seconds).  When non-empty
        /// the metronome uses event-based click generation instead of the
        /// constant-BPM grid, which avoids drift on tracks with subtle tempo changes.
        beat_times: Arc<Vec<f64>>,
        /// Explicit downbeat times paired with beat_times.
        downbeat_times: Arc<Vec<f64>>,
        metronome_enabled: bool,
    },

    // -- Stem mixing --------------------------------------------------------
    /// Decode four stem wav files and switch to stem mixing mode.
    /// Stems play from the current position with the current pitch/tempo.
    LoadStems {
        vocals: PathBuf,
        drums: PathBuf,
        bass: PathBuf,
        other: PathBuf,
    },
    /// Per-stem volume (0.0 - 1.0). `idx`: 0=Vocals 1=Drums 2=Bass 3=Other.
    SetStemVolume {
        idx: usize,
        vol: f32,
    },
    /// Mute or unmute a stem.
    SetStemMuted {
        idx: usize,
        muted: bool,
    },
    /// Switch back to single-track playback (re-creates output from cached decode).
    SwitchToOriginal,
}

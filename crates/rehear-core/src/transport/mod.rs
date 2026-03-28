use std::path::PathBuf;
use std::time::Duration;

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

/// Snapshot of engine state sent to the UI.
#[derive(Debug, Clone)]
pub struct TransportStatus {
    pub state: PlaybackState,
    pub position: Duration,
    pub duration: Duration,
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
    SetCountIn { bars: u8, on_loop: bool, bpm: f64, beats_per_bar: u8 },
}

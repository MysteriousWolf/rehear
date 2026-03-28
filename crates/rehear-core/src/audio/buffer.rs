use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Thread-safe frame cursor for a decoded audio buffer.
/// A "frame" is one sample per channel (position independent of channel count).
pub struct PlaybackCursor {
    frame: Arc<AtomicUsize>,
    pub total_frames: usize,
    pub sample_rate: u32,
}

impl PlaybackCursor {
    pub fn new(total_frames: usize, sample_rate: u32) -> Self {
        Self {
            frame: Arc::new(AtomicUsize::new(0)),
            total_frames,
            sample_rate,
        }
    }

    /// Clone the inner Arc so the audio callback can share it lock-free.
    pub fn frame_arc(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.frame)
    }

    pub fn frame(&self) -> usize {
        self.frame.load(Ordering::Relaxed)
    }

    pub fn seek(&self, pos: Duration) {
        let frame = (pos.as_secs_f64() * self.sample_rate as f64) as usize;
        self.frame
            .store(frame.min(self.total_frames), Ordering::Relaxed);
    }

    pub fn seek_frame(&self, frame: usize) {
        self.frame
            .store(frame.min(self.total_frames), Ordering::Relaxed);
    }

    pub fn position(&self) -> Duration {
        Duration::from_secs_f64(self.frame() as f64 / self.sample_rate as f64)
    }

    pub fn is_at_end(&self) -> bool {
        self.frame() >= self.total_frames
    }

    pub fn reset(&self) {
        self.frame.store(0, Ordering::Relaxed);
    }
}

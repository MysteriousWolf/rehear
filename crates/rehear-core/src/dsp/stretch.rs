/// Rubberband pitch/tempo processor.
///
/// Wraps the librubberband C API in RealTime mode. The stretcher is NOT
/// thread-safe -- create it on the audio callback thread and never move it
/// after that (enforced via the `!Sync` default, overridden `Send` only for
/// the initial move into the callback closure).
use std::os::raw::{c_int, c_uint};

use tracing::debug;

// ---------------------------------------------------------------------------
// Raw C bindings
// ---------------------------------------------------------------------------

// The rubberband C header uses an opaque struct pointer.
#[repr(C)]
struct RubberBandState_ {
    _opaque: [u8; 0],
}
type RubberBandState = *mut RubberBandState_;

type RubberBandOptions = c_int;

// RealTime mode flags
const OPT_PROCESS_REALTIME: RubberBandOptions = 0x0000_0001;
// Disable rubberband's internal threading -- we drive it ourselves.
const OPT_THREADING_NEVER: RubberBandOptions = 0x0001_0000;
// Higher-quality pitch shift (phase-vocoder consistency).
const OPT_PITCH_HIGH_CONSISTENCY: RubberBandOptions = 0x0400_0000;

#[link(name = "rubberband")]
unsafe extern "C" {
    fn rubberband_new(
        sample_rate: c_uint,
        channels: c_uint,
        options: RubberBandOptions,
        initial_time_ratio: f64,
        initial_pitch_scale: f64,
    ) -> RubberBandState;

    fn rubberband_delete(state: RubberBandState);
    fn rubberband_reset(state: RubberBandState);

    fn rubberband_set_time_ratio(state: RubberBandState, ratio: f64);
    fn rubberband_set_pitch_scale(state: RubberBandState, scale: f64);

    fn rubberband_get_preferred_start_pad(state: RubberBandState) -> c_uint;
    fn rubberband_get_samples_required(state: RubberBandState) -> c_uint;

    fn rubberband_process(
        state: RubberBandState,
        input: *const *const f32,
        samples: c_uint,
        r#final: c_int,
    );

    fn rubberband_available(state: RubberBandState) -> c_int;

    fn rubberband_retrieve(
        state: RubberBandState,
        output: *const *mut f32,
        samples: c_uint,
    ) -> c_uint;
}

// ---------------------------------------------------------------------------
// Safe wrapper
// ---------------------------------------------------------------------------

/// Maximum frames processed in a single `process()` or `retrieve()` call.
/// Pre-allocated per-channel scratch buffers are sized to this.
pub const MAX_BLOCK: usize = 8192;

/// Safe wrapper around a rubberband RealTime stretcher.
///
/// Not thread-safe -- intended to live exclusively on the audio callback thread
/// after being moved there once.
pub struct PitchTempoProcessor {
    state: RubberBandState,
    pub channels: usize,
    /// Per-channel input scratch buffers (decoded_channels x MAX_BLOCK).
    pub in_bufs: Vec<Vec<f32>>,
    /// Per-channel output scratch buffers (decoded_channels x MAX_BLOCK).
    pub out_bufs: Vec<Vec<f32>>,
}

// SAFETY: rubberband state is a C heap allocation. We only access it from
// the audio thread after the initial send, and OPT_THREADING_NEVER is set.
unsafe impl Send for PitchTempoProcessor {}

impl PitchTempoProcessor {
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        let options =
            OPT_PROCESS_REALTIME | OPT_THREADING_NEVER | OPT_PITCH_HIGH_CONSISTENCY;

        let state = unsafe {
            rubberband_new(sample_rate, channels as c_uint, options, 1.0, 1.0)
        };
        assert!(!state.is_null(), "rubberband_new returned null");

        debug!(sample_rate, channels, "rubberband stretcher created");

        let in_bufs = vec![vec![0.0f32; MAX_BLOCK]; channels];
        let out_bufs = vec![vec![0.0f32; MAX_BLOCK]; channels];

        Self { state, channels, in_bufs, out_bufs }
    }

    /// Reset internal state (call after a seek or stop).
    pub fn reset(&mut self) {
        unsafe { rubberband_reset(self.state) };
    }

    /// `ratio` = output_duration / input_duration. 0.75 = 75% speed.
    pub fn set_time_ratio(&mut self, ratio: f64) {
        unsafe { rubberband_set_time_ratio(self.state, ratio) };
    }

    /// `scale` = output_freq / input_freq. 2^(semitones/12).
    pub fn set_pitch_scale(&mut self, scale: f64) {
        unsafe { rubberband_set_pitch_scale(self.state, scale) };
    }

    /// Frames of start-pad silence to feed before actual audio (reduces
    /// initial output latency).
    pub fn preferred_start_pad(&self) -> usize {
        unsafe { rubberband_get_preferred_start_pad(self.state) as usize }
    }

    /// How many input frames rubberband wants right now.
    pub fn samples_required(&self) -> usize {
        unsafe { rubberband_get_samples_required(self.state) as usize }
    }

    /// Feed `frames` input frames from `self.in_bufs` (per-channel layout).
    /// The caller must fill `self.in_bufs[ch][0..frames]` before calling.
    pub fn process(&mut self, frames: usize, is_final: bool) {
        let ptrs: Vec<*const f32> =
            self.in_bufs.iter().map(|v| v.as_ptr()).collect();
        unsafe {
            rubberband_process(
                self.state,
                ptrs.as_ptr(),
                frames as c_uint,
                is_final as c_int,
            );
        }
    }

    /// How many output frames are ready to retrieve.
    pub fn available(&self) -> usize {
        let n = unsafe { rubberband_available(self.state) };
        n.max(0) as usize
    }

    /// Retrieve up to `frames` output frames into `self.out_bufs`.
    /// Returns the number actually retrieved.
    pub fn retrieve(&mut self, frames: usize) -> usize {
        let ptrs: Vec<*mut f32> =
            self.out_bufs.iter_mut().map(|v| v.as_mut_ptr()).collect();
        unsafe {
            rubberband_retrieve(self.state, ptrs.as_ptr(), frames as c_uint) as usize
        }
    }

    /// Pre-fill the stretcher with `preferred_start_pad()` frames of silence
    /// so the first `retrieve()` call has no extra latency.
    pub fn prime(&mut self) {
        let pad = self.preferred_start_pad();
        if pad == 0 {
            return;
        }
        // Feed silence in MAX_BLOCK-sized chunks.
        let mut remaining = pad;
        while remaining > 0 {
            let n = remaining.min(MAX_BLOCK);
            for buf in self.in_bufs.iter_mut() {
                buf[..n].fill(0.0);
            }
            self.process(n, false);
            remaining -= n;
        }
        // Drain any output produced by the pad (we discard it).
        loop {
            let avail = self.available();
            if avail == 0 {
                break;
            }
            self.retrieve(avail.min(MAX_BLOCK));
        }
        debug!(pad, "rubberband start pad primed");
    }
}

impl Drop for PitchTempoProcessor {
    fn drop(&mut self) {
        unsafe { rubberband_delete(self.state) };
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Convert a semitone count to a pitch scale ratio.
/// Positive = up, negative = down.
pub fn semitones_to_ratio(semitones: i8) -> f64 {
    2.0_f64.powf(semitones as f64 / 12.0)
}

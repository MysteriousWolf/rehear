use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use tracing::{debug, error, info, warn};

use crate::audio::decoder::decode_file;
use crate::audio::output::AudioOutput;
use crate::dsp::stretch::semitones_to_ratio;
use crate::transport::{EngineCommand, LoopRegion, PlaybackState, TransportStatus};

/// Handle to the background audio engine.
/// Drop this to shut down the engine thread (command channel closes).
pub struct Engine {
    cmd_tx: Sender<EngineCommand>,
    status_rx: Receiver<TransportStatus>,
}

impl Engine {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<EngineCommand>();
        let (status_tx, status_rx) = crossbeam_channel::unbounded::<TransportStatus>();

        thread::Builder::new()
            .name("rehear-engine".into())
            .spawn(move || run_engine(cmd_rx, status_tx))
            .expect("failed to spawn engine thread");

        Self { cmd_tx, status_rx }
    }

    /// Send a command to the engine. Logs an error and does nothing if the
    /// engine thread has exited.
    pub fn send(&self, cmd: EngineCommand) {
        if let Err(e) = self.cmd_tx.send(cmd) {
            error!(err = %e, "failed to send engine command");
        }
    }

    /// Clone the command sender so the Iced app can hold it in state.
    pub fn cmd_sender(&self) -> Sender<EngineCommand> {
        self.cmd_tx.clone()
    }

    /// Clone the status receiver for the Iced subscription.
    pub fn status_receiver(&self) -> Receiver<TransportStatus> {
        self.status_rx.clone()
    }

    /// Drain all pending status messages and return the most recent one.
    /// Call this from the UI thread on every tick to get the latest engine state.
    pub fn drain_status(&self) -> Option<TransportStatus> {
        let mut latest = None;
        while let Ok(s) = self.status_rx.try_recv() {
            latest = Some(s);
        }
        latest
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Engine thread
// ---------------------------------------------------------------------------

fn run_engine(cmd_rx: Receiver<EngineCommand>, status_tx: Sender<TransportStatus>) {
    info!("engine thread started");

    let mut output: Option<AudioOutput> = None;
    let mut state = PlaybackState::Stopped;
    let mut duration = Duration::ZERO;
    // Persisted DSP settings, applied to new AudioOutput instances on load.
    let mut pitch_shift: i8 = 0;
    let mut tempo_ratio: f64 = 1.0;
    // Loop state
    let mut loop_region: Option<LoopRegion> = None;
    let mut loop_delay = Duration::ZERO;
    // When Some, audio is silenced and we wait until this instant to restart.
    let mut loop_wait_until: Option<Instant> = None;
    let mut last_status_log = Instant::now();

    loop {
        // Drain all pending commands before sleeping.
        loop {
            match cmd_rx.try_recv() {
                Ok(cmd) => handle_command(
                    cmd,
                    &mut output,
                    &mut state,
                    &mut duration,
                    &mut pitch_shift,
                    &mut tempo_ratio,
                    &mut loop_region,
                    &mut loop_delay,
                    &mut loop_wait_until,
                ),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    info!("engine command channel closed, shutting down");
                    return;
                }
            }
        }

        if state == PlaybackState::Playing {
            // Check whether the playback position has reached the loop end.
            // Only fire once per boundary (loop_wait_until guards re-entry).
            if let (Some(region), Some(ao)) = (loop_region, &output) {
                if loop_wait_until.is_none() && ao.position() >= region.end {
                    info!(
                        pos_secs = ao.position().as_secs_f64(),
                        end_secs = region.end.as_secs_f64(),
                        delay_ms = loop_delay.as_millis(),
                        "loop boundary reached"
                    );
                    ao.pause();
                    ao.seek(region.start); // sets flush flag; rubberband resets on next play
                    loop_wait_until = Some(Instant::now() + loop_delay);
                    debug!("loop delay started");
                }
            }

            // Resume playback once the loop delay has elapsed.
            if let Some(until) = loop_wait_until {
                if Instant::now() >= until {
                    loop_wait_until = None;
                    if let Some(ref ao) = output {
                        ao.play();
                        info!("loop restarted");
                    }
                }
            }
        }

        // Detect end of playback (skip while waiting for the loop delay).
        if state == PlaybackState::Playing && loop_wait_until.is_none() {
            if let Some(ref ao) = output {
                if ao.is_at_end() {
                    if let Some(region) = loop_region {
                        // Track ended while looping; restart from loop start.
                        ao.seek(region.start);
                        ao.play();
                        info!("track end reached during loop, restarting from loop start");
                    } else {
                        state = PlaybackState::Stopped;
                        info!("playback reached end of track");
                    }
                }
            }
        }

        // Push status to UI channel; drop if receiver is slow.
        if let Some(ref ao) = output {
            let status = TransportStatus {
                state,
                position: ao.position(),
                duration,
            };
            let _ = status_tx.send(status);

            // Log position roughly once per second.
            if state == PlaybackState::Playing && last_status_log.elapsed() >= Duration::from_secs(1)
            {
                debug!(
                    position_secs = ao.position().as_secs_f64(),
                    "playback position"
                );
                last_status_log = Instant::now();
            }
        }

        thread::sleep(Duration::from_millis(33));
    }
}

fn handle_command(
    cmd: EngineCommand,
    output: &mut Option<AudioOutput>,
    state: &mut PlaybackState,
    duration: &mut Duration,
    pitch_shift: &mut i8,
    tempo_ratio: &mut f64,
    loop_region: &mut Option<LoopRegion>,
    loop_delay: &mut Duration,
    loop_wait_until: &mut Option<Instant>,
) {
    debug!(?cmd, "engine command");

    match cmd {
        EngineCommand::LoadFile(path) => {
            *output = None;
            *state = PlaybackState::Stopped;
            *duration = Duration::ZERO;
            *loop_wait_until = None;

            info!(path = %path.display(), "loading file");
            match decode_file(&path) {
                Ok(audio) => {
                    *duration = audio.duration;
                    match AudioOutput::new(&audio) {
                        Ok(ao) => {
                            // Apply persisted DSP settings immediately.
                            ao.set_pitch_scale(semitones_to_ratio(*pitch_shift));
                            ao.set_time_ratio(*tempo_ratio);
                            info!(
                                duration_secs = audio.duration.as_secs_f64(),
                                pitch_shift,
                                tempo_ratio,
                                "track loaded"
                            );
                            *output = Some(ao);
                        }
                        Err(e) => error!(err = %e, "failed to open audio output"),
                    }
                }
                Err(e) => error!(err = %e, "decode failed"),
            }
        }

        EngineCommand::Play => match output {
            Some(ao) => {
                ao.play();
                *state = PlaybackState::Playing;
                info!("playback started");
            }
            None => warn!("play command received but no track is loaded"),
        },

        EngineCommand::Pause => {
            if let Some(ao) = output {
                ao.pause();
                *state = PlaybackState::Paused;
                *loop_wait_until = None; // cancel any pending loop delay
                debug!("playback paused");
            }
        }

        EngineCommand::Stop => {
            if let Some(ao) = output {
                ao.stop();
                *state = PlaybackState::Stopped;
                *loop_wait_until = None; // cancel any pending loop delay
                debug!("playback stopped");
            }
        }

        EngineCommand::Seek(pos) => {
            if let Some(ao) = output {
                ao.seek(pos);
                debug!(pos = ?pos, "seek");
            }
        }

        EngineCommand::SetPitchShift(semitones) => {
            *pitch_shift = semitones;
            let scale = semitones_to_ratio(semitones);
            info!(semitones, scale, "pitch shift updated");
            if let Some(ao) = output {
                ao.set_pitch_scale(scale);
            }
        }

        EngineCommand::SetTempoRatio(ratio) => {
            *tempo_ratio = ratio;
            info!(ratio, "tempo ratio updated");
            if let Some(ao) = output {
                ao.set_time_ratio(ratio);
            }
        }

        EngineCommand::SetLoopRegion(region) => {
            *loop_region = region;
            *loop_wait_until = None; // cancel any in-flight delay
            match region {
                Some(r) => {
                    let region_ms = (r.end - r.start).as_millis();
                    if region_ms < 100 {
                        warn!(region_ms, "loop region is very short (< 100 ms); expect imprecision");
                    }
                    info!(
                        start_secs = r.start.as_secs_f64(),
                        end_secs = r.end.as_secs_f64(),
                        "loop region set"
                    );
                }
                None => info!("loop region cleared"),
            }
        }

        EngineCommand::SetLoopDelay(delay) => {
            debug!(delay_ms = delay.as_millis(), "loop delay updated");
            *loop_delay = delay;
        }

        EngineCommand::SetCountIn { .. } => {
            debug!(?cmd, "command not yet implemented");
        }
    }
}

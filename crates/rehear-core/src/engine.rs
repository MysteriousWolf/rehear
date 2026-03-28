use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use tracing::{debug, error, info, warn};

use crate::audio::decoder::decode_file;
use crate::audio::output::AudioOutput;
use crate::transport::{EngineCommand, PlaybackState, TransportStatus};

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
    let mut last_status_log = Instant::now();

    loop {
        // Drain all pending commands before sleeping.
        loop {
            match cmd_rx.try_recv() {
                Ok(cmd) => handle_command(cmd, &mut output, &mut state, &mut duration),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    info!("engine command channel closed, shutting down");
                    return;
                }
            }
        }

        // Detect end of playback.
        if state == PlaybackState::Playing {
            if let Some(ref ao) = output {
                if ao.is_at_end() {
                    state = PlaybackState::Stopped;
                    info!("playback reached end of track");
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
) {
    debug!(?cmd, "engine command");

    match cmd {
        EngineCommand::LoadFile(path) => {
            // Drop the old output stream before decoding.
            *output = None;
            *state = PlaybackState::Stopped;
            *duration = Duration::ZERO;

            info!(path = %path.display(), "loading file");
            match decode_file(&path) {
                Ok(audio) => {
                    *duration = audio.duration;
                    match AudioOutput::new(&audio) {
                        Ok(ao) => {
                            info!(duration_secs = audio.duration.as_secs_f64(), "track loaded");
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
                debug!("playback paused");
            }
        }

        EngineCommand::Stop => {
            if let Some(ao) = output {
                ao.stop();
                *state = PlaybackState::Stopped;
                debug!("playback stopped");
            }
        }

        EngineCommand::Seek(pos) => {
            if let Some(ao) = output {
                ao.seek(pos);
                debug!(pos = ?pos, "seek");
            }
        }

        EngineCommand::SetPitchShift(_)
        | EngineCommand::SetTempoRatio(_)
        | EngineCommand::SetLoopRegion(_)
        | EngineCommand::SetLoopDelay(_)
        | EngineCommand::SetCountIn { .. } => {
            debug!(?cmd, "command not yet implemented");
        }
    }
}

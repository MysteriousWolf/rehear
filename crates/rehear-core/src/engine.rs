use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use tracing::{debug, error, info, warn};

use std::sync::Arc;

use crate::audio::decoder::{DecodedAudio, decode_file};
use crate::audio::output::AudioOutput;
use crate::dsp::analysis::TempoSection;
use crate::dsp::click::{generate_click_track, generate_click_track_for_sections, generate_click_track_from_events, generate_clicks};
use crate::dsp::stretch::semitones_to_ratio;
use crate::transport::{EngineCommand, LoadedPayload, LoopRegion, PlaybackState, TransportStatus};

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

    /// Drain all pending status messages in arrival order.
    ///
    /// Returns a `Vec` rather than the most-recent-only so that a `TrackLoaded`
    /// payload (present at most once, right after a file loads) is never
    /// silently discarded by a flood of position ticks.
    pub fn drain_status(&self) -> Vec<TransportStatus> {
        let mut statuses = Vec::new();
        while let Ok(s) = self.status_rx.try_recv() {
            statuses.push(s);
        }
        statuses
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
    // Count-in state
    let mut count_in_bars: u8 = 0;
    let mut count_in_on_loop: bool = false;
    let mut count_in_bpm: f64 = 0.0;
    let mut count_in_beats_per_bar: u8 = 4;
    let mut count_in_beat_offset_secs: f64 = 0.0;
    let mut count_in_downbeat_phase: u8 = 0;
    let mut count_in_tempo_sections: Arc<Vec<TempoSection>> = Arc::new(Vec::new());
    let mut count_in_beat_times: Arc<Vec<f64>> = Arc::new(Vec::new());
    let mut count_in_downbeat_times: Arc<Vec<f64>> = Arc::new(Vec::new());
    let mut metronome_enabled: bool = false;
    // Active click-track output; None when no count-in is playing.
    let mut count_in_output: Option<AudioOutput> = None;
    // Active synchronized metronome output.
    let mut metronome_output: Option<AudioOutput> = None;
    // When true a count-in just finished and main playback should start.
    let mut count_in_pending_play: bool = false;
    let mut last_status_log = Instant::now();
    // Stem state
    let mut in_stem_mode: bool = false;
    // Cached original decoded audio so SwitchToOriginal doesn't re-read the file.
    let mut original_audio: Option<DecodedAudio> = None;

    loop {
        // Drain all pending commands before sleeping.
        loop {
            match cmd_rx.try_recv() {
                Ok(cmd) => {
                    if let Some(one_shot) = handle_command(
                        cmd,
                        &mut output,
                        &mut state,
                        &mut duration,
                        &mut pitch_shift,
                        &mut tempo_ratio,
                        &mut loop_region,
                        &mut loop_delay,
                        &mut loop_wait_until,
                        &mut count_in_bars,
                        &mut count_in_on_loop,
                        &mut count_in_bpm,
                        &mut count_in_beats_per_bar,
                        &mut count_in_beat_offset_secs,
                        &mut count_in_downbeat_phase,
                        &mut count_in_tempo_sections,
                        &mut count_in_beat_times,
                        &mut count_in_downbeat_times,
                        &mut metronome_enabled,
                        &mut count_in_output,
                        &mut metronome_output,
                        &mut count_in_pending_play,
                        &mut in_stem_mode,
                        &mut original_audio,
                    ) {
                        let _ = status_tx.send(one_shot);
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    info!("engine command channel closed, shutting down");
                    return;
                }
            }
        }

        // When a count-in finishes, start main audio.
        if count_in_pending_play {
            if let Some(ref cio) = count_in_output {
                if cio.is_at_end() {
                    count_in_output = None;
                    count_in_pending_play = false;
                    if let Some(ref ao) = output {
                        ao.play();
                        sync_metronome_playback(
                            &mut metronome_output,
                            metronome_enabled,
                            Some(ao),
                            count_in_bpm,
                            count_in_beats_per_bar,
                            count_in_beat_offset_secs,
                            count_in_downbeat_phase,
                            count_in_tempo_sections.as_ref(),
                            count_in_beat_times.as_ref(),
                            count_in_downbeat_times.as_ref(),
                            tempo_ratio,
                            duration,
                        );
                        info!("count-in finished, starting playback");
                    }
                }
            } else {
                // count_in_output was dropped externally; start main audio now.
                count_in_pending_play = false;
                if let Some(ref ao) = output {
                    ao.play();
                    sync_metronome_playback(
                        &mut metronome_output,
                        metronome_enabled,
                        Some(ao),
                        count_in_bpm,
                        count_in_beats_per_bar,
                        count_in_beat_offset_secs,
                        count_in_downbeat_phase,
                        count_in_tempo_sections.as_ref(),
                        count_in_beat_times.as_ref(),
                        count_in_downbeat_times.as_ref(),
                        tempo_ratio,
                        duration,
                    );
                }
            }
        }

        if state == PlaybackState::Playing {
            // Check whether the playback position has reached the loop end.
            // Only fire once per boundary (loop_wait_until guards re-entry).
            if let (Some(region), Some(ao)) = (loop_region, &output) {
                if loop_wait_until.is_none()
                    && !count_in_pending_play
                    && ao.position() >= region.end
                {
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
                    if count_in_on_loop && count_in_bars > 0 && count_in_bpm > 0.0 {
                        count_in_output =
                            start_count_in(count_in_bpm, count_in_bars, count_in_beats_per_bar);
                        if count_in_output.is_some() {
                            count_in_pending_play = true;
                            info!("count-in started for loop restart");
                        } else {
                            if let Some(ref ao) = output {
                                ao.play();
                            }
                            sync_metronome_playback(
                                &mut metronome_output,
                                metronome_enabled,
                                output.as_ref(),
                                count_in_bpm,
                                count_in_beats_per_bar,
                                count_in_beat_offset_secs,
                                count_in_downbeat_phase,
                                count_in_tempo_sections.as_ref(),
                                count_in_beat_times.as_ref(),
                                count_in_downbeat_times.as_ref(),
                                tempo_ratio,
                                duration,
                            );
                            info!("loop restarted");
                        }
                    } else {
                        if let Some(ref ao) = output {
                            ao.play();
                            sync_metronome_playback(
                                &mut metronome_output,
                                metronome_enabled,
                                Some(ao),
                                count_in_bpm,
                                count_in_beats_per_bar,
                                count_in_beat_offset_secs,
                                count_in_downbeat_phase,
                                count_in_tempo_sections.as_ref(),
                                count_in_beat_times.as_ref(),
                                count_in_downbeat_times.as_ref(),
                                tempo_ratio,
                                duration,
                            );
                            info!("loop restarted");
                        }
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
                loaded: None,
                stems_active: in_stem_mode,
            };
            let _ = status_tx.send(status);

            // Log position roughly once per second.
            if state == PlaybackState::Playing
                && last_status_log.elapsed() >= Duration::from_secs(1)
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

/// Returns `Some(status)` when a one-shot status should be sent immediately
/// (currently only on successful `LoadFile`).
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
    count_in_bars: &mut u8,
    count_in_on_loop: &mut bool,
    count_in_bpm: &mut f64,
    count_in_beats_per_bar: &mut u8,
    count_in_beat_offset_secs: &mut f64,
    count_in_downbeat_phase: &mut u8,
    count_in_tempo_sections: &mut Arc<Vec<TempoSection>>,
    count_in_beat_times: &mut Arc<Vec<f64>>,
    count_in_downbeat_times: &mut Arc<Vec<f64>>,
    metronome_enabled: &mut bool,
    count_in_output: &mut Option<AudioOutput>,
    metronome_output: &mut Option<AudioOutput>,
    count_in_pending_play: &mut bool,
    in_stem_mode: &mut bool,
    original_audio: &mut Option<DecodedAudio>,
) -> Option<TransportStatus> {
    debug!(?cmd, "engine command");

    match cmd {
        EngineCommand::LoadFile(path) => {
            *output = None;
            *metronome_output = None;
            *original_audio = None;
            *in_stem_mode = false;
            *state = PlaybackState::Stopped;
            *duration = Duration::ZERO;
            *loop_wait_until = None;

            info!(path = %path.display(), "loading file");
            match decode_file(&path) {
                Ok(audio) => {
                    *duration = audio.duration;
                    match AudioOutput::new(&audio) {
                        Ok(ao) => {
                            ao.set_pitch_scale(semitones_to_ratio(*pitch_shift));
                            ao.set_time_ratio(*tempo_ratio);
                            info!(
                                duration_secs = audio.duration.as_secs_f64(),
                                pitch_shift, tempo_ratio, "track loaded"
                            );
                            let one_shot = TransportStatus {
                                state: PlaybackState::Stopped,
                                position: Duration::ZERO,
                                duration: audio.duration,
                                loaded: Some(LoadedPayload {
                                    sample_rate: audio.sample_rate,
                                    channels: audio.channels,
                                    waveform_samples: Arc::clone(&audio.waveform_samples),
                                    peaks: Arc::new(audio.peaks.clone()),
                                }),
                                stems_active: false,
                            };
                            *output = Some(ao);
                            *original_audio = Some(audio);
                            return Some(one_shot);
                        }
                        Err(e) => error!(err = %e, "failed to open audio output"),
                    }
                }
                Err(e) => error!(err = %e, "decode failed"),
            }
        }

        EngineCommand::Play => match output {
            Some(_) => {
                *state = PlaybackState::Playing;
                if *count_in_bars > 0 && *count_in_bpm > 0.0 {
                    *count_in_output =
                        start_count_in(*count_in_bpm, *count_in_bars, *count_in_beats_per_bar);
                    if count_in_output.is_some() {
                        *count_in_pending_play = true;
                        info!(
                            bars = *count_in_bars,
                            bpm = *count_in_bpm,
                            "count-in started"
                        );
                    } else {
                        output.as_ref().unwrap().play();
                        sync_metronome_playback(
                            metronome_output,
                            *metronome_enabled,
                            output.as_ref(),
                            *count_in_bpm,
                            *count_in_beats_per_bar,
                            *count_in_beat_offset_secs,
                            *count_in_downbeat_phase,
                            count_in_tempo_sections.as_ref(),
                            count_in_beat_times.as_ref(),
                            count_in_downbeat_times.as_ref(),
                            *tempo_ratio,
                            *duration,
                        );
                        info!("playback started");
                    }
                } else {
                    output.as_ref().unwrap().play();
                    sync_metronome_playback(
                        metronome_output,
                        *metronome_enabled,
                        output.as_ref(),
                        *count_in_bpm,
                        *count_in_beats_per_bar,
                        *count_in_beat_offset_secs,
                        *count_in_downbeat_phase,
                        count_in_tempo_sections.as_ref(),
                        count_in_beat_times.as_ref(),
                        count_in_downbeat_times.as_ref(),
                        *tempo_ratio,
                        *duration,
                    );
                    info!("playback started");
                }
            }
            None => warn!("play command received but no track is loaded"),
        },

        EngineCommand::Pause => {
            *count_in_output = None;
            *count_in_pending_play = false;
            if let Some(mo) = metronome_output.as_ref() {
                mo.pause();
            }
            if let Some(ao) = output {
                ao.pause();
                *state = PlaybackState::Paused;
                *loop_wait_until = None;
                debug!("playback paused");
            }
        }

        EngineCommand::Stop => {
            *count_in_output = None;
            *count_in_pending_play = false;
            if let Some(mo) = metronome_output.as_ref() {
                mo.stop();
            }
            if let Some(ao) = output {
                ao.stop();
                *state = PlaybackState::Stopped;
                *loop_wait_until = None;
                debug!("playback stopped");
            }
        }

        EngineCommand::Seek(pos) => {
            if let Some(ao) = output {
                ao.seek(pos);
                if let Some(mo) = metronome_output.as_ref() {
                    mo.seek(pos);
                }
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
            if let Some(mo) = metronome_output.as_ref() {
                mo.set_time_ratio(ratio);
            }
        }

        EngineCommand::SetLoopRegion(region) => {
            *loop_region = region;
            *loop_wait_until = None; // cancel any in-flight delay
            match region {
                Some(r) => {
                    let region_ms = (r.end - r.start).as_millis();
                    if region_ms < 100 {
                        warn!(
                            region_ms,
                            "loop region is very short (< 100 ms); expect imprecision"
                        );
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

        EngineCommand::SetCountIn {
            bars,
            on_loop,
            bpm,
            beats_per_bar,
            beat_offset_secs,
            downbeat_phase,
            tempo_sections,
            beat_times,
            downbeat_times,
            metronome_enabled: next_metronome_enabled,
        } => {
            *count_in_bars = bars;
            *count_in_on_loop = on_loop;
            *count_in_bpm = bpm;
            *count_in_beats_per_bar = beats_per_bar;
            *count_in_beat_offset_secs = beat_offset_secs;
            *count_in_downbeat_phase = downbeat_phase;
            *count_in_tempo_sections = tempo_sections;
            *count_in_beat_times = beat_times;
            *count_in_downbeat_times = downbeat_times;
            *metronome_enabled = next_metronome_enabled;
            if !*metronome_enabled || bpm <= 0.0 {
                *metronome_output = None;
            } else if *state == PlaybackState::Playing && !*count_in_pending_play {
                sync_metronome_playback(
                    metronome_output,
                    *metronome_enabled,
                    output.as_ref(),
                    *count_in_bpm,
                    *count_in_beats_per_bar,
                    *count_in_beat_offset_secs,
                    *count_in_downbeat_phase,
                    count_in_tempo_sections.as_ref(),
                    count_in_beat_times.as_ref(),
                    count_in_downbeat_times.as_ref(),
                    *tempo_ratio,
                    *duration,
                );
            }
            debug!(
                bars,
                on_loop,
                bpm,
                beats_per_bar,
                metronome_enabled = *metronome_enabled,
                "count-in configured"
            );
        }

        // -- Stem commands --------------------------------------------------
        EngineCommand::LoadStems {
            vocals,
            drums,
            bass,
            other,
        } => {
            let current_pos = output.as_ref().map(|ao| ao.position());
            let current_playing = *state == PlaybackState::Playing;

            info!("decoding stems (blocking engine thread briefly)");
            let stem_paths = [vocals, drums, bass, other];

            let decoded: Result<Vec<_>, _> = stem_paths
                .iter()
                .map(|p| decode_file(p).map_err(|e| format!("{e}")))
                .collect();

            match decoded {
                Ok(stems) => {
                    match AudioOutput::new_stems(&[&stems[0], &stems[1], &stems[2], &stems[3]]) {
                        Ok(ao) => {
                            ao.set_pitch_scale(semitones_to_ratio(*pitch_shift));
                            ao.set_time_ratio(*tempo_ratio);
                            if let Some(pos) = current_pos {
                                ao.seek(pos);
                            }
                            if current_playing {
                                ao.play();
                            }
                            *output = Some(ao);
                            sync_metronome_playback(
                                metronome_output,
                                *metronome_enabled,
                                output.as_ref(),
                                *count_in_bpm,
                                *count_in_beats_per_bar,
                                *count_in_beat_offset_secs,
                                *count_in_downbeat_phase,
                                count_in_tempo_sections.as_ref(),
                                count_in_beat_times.as_ref(),
                                count_in_downbeat_times.as_ref(),
                                *tempo_ratio,
                                *duration,
                            );
                            *in_stem_mode = true;
                            info!("switched to stem mixing mode");
                        }
                        Err(e) => error!(err = %e, "failed to open stem audio output"),
                    }
                }
                Err(e) => error!(err = %e, "failed to decode stem file"),
            }
        }

        EngineCommand::SetStemVolume { idx, vol } => {
            if let Some(ao) = output.as_ref() {
                ao.set_stem_volume(idx, vol);
            }
        }

        EngineCommand::SetStemMuted { idx, muted } => {
            if let Some(ao) = output.as_ref() {
                ao.set_stem_muted(idx, muted);
            }
        }

        EngineCommand::SwitchToOriginal => {
            if !*in_stem_mode {
                return None;
            }
            if let Some(audio) = original_audio.as_ref() {
                let current_pos = output.as_ref().map(|ao| ao.position());
                let current_playing = *state == PlaybackState::Playing;
                match AudioOutput::new(audio) {
                    Ok(ao) => {
                        ao.set_pitch_scale(semitones_to_ratio(*pitch_shift));
                        ao.set_time_ratio(*tempo_ratio);
                        if let Some(pos) = current_pos {
                            ao.seek(pos);
                        }
                        if current_playing {
                            ao.play();
                        }
                        *output = Some(ao);
                        sync_metronome_playback(
                            metronome_output,
                            *metronome_enabled,
                            output.as_ref(),
                            *count_in_bpm,
                            *count_in_beats_per_bar,
                            *count_in_beat_offset_secs,
                            *count_in_downbeat_phase,
                            count_in_tempo_sections.as_ref(),
                            count_in_beat_times.as_ref(),
                            count_in_downbeat_times.as_ref(),
                            *tempo_ratio,
                            *duration,
                        );
                        *in_stem_mode = false;
                        info!("switched back to original audio");
                    }
                    Err(e) => error!(err = %e, "failed to reopen original audio output"),
                }
            } else {
                warn!("SwitchToOriginal: no cached original audio");
            }
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Count-in helper
// ---------------------------------------------------------------------------

/// Generate a click track and open an AudioOutput for it.
/// Returns None if the click track is empty or the output fails to open.
fn start_count_in(bpm: f64, bars: u8, beats_per_bar: u8) -> Option<AudioOutput> {
    const CLICK_SR: u32 = 44100;
    let click_samples = generate_clicks(bpm, bars, beats_per_bar, CLICK_SR);
    if click_samples.is_empty() {
        return None;
    }
    let total_frames = click_samples.len();
    let duration = std::time::Duration::from_secs_f64(total_frames as f64 / CLICK_SR as f64);
    let waveform_samples = std::sync::Arc::new(click_samples.clone());
    let audio = DecodedAudio {
        samples: std::sync::Arc::new(click_samples),
        waveform_samples,
        sample_rate: CLICK_SR,
        channels: 1,
        duration,
        peaks: vec![],
    };
    match AudioOutput::new(&audio) {
        Ok(ao) => {
            ao.play();
            Some(ao)
        }
        Err(e) => {
            error!(err = %e, "failed to open count-in audio output");
            None
        }
    }
}

fn start_metronome(
    bpm: f64,
    beats_per_bar: u8,
    beat_offset_secs: f64,
    downbeat_phase: u8,
    tempo_sections: &[TempoSection],
    beat_times: &[f64],
    downbeat_times: &[f64],
    duration: Duration,
) -> Option<AudioOutput> {
    const CLICK_SR: u32 = 44100;
    if bpm <= 0.0 || beats_per_bar == 0 || duration.is_zero() {
        return None;
    }

    // Prefer event-based generation when explicit beat times are available;
    // this tracks the actual beats without drift, even when tempo is slightly unsteady.
    let click_samples = if !beat_times.is_empty() {
        generate_click_track_from_events(
            duration.as_secs_f64(),
            CLICK_SR,
            beat_times,
            downbeat_times,
        )
    } else if !tempo_sections.is_empty() {
        generate_click_track_for_sections(
            duration.as_secs_f64(),
            tempo_sections,
            beats_per_bar,
            CLICK_SR,
            beat_offset_secs,
            downbeat_phase,
        )
    } else {
        generate_click_track(
            duration.as_secs_f64(),
            bpm,
            beats_per_bar,
            CLICK_SR,
            beat_offset_secs,
            downbeat_phase,
        )
    };
    if click_samples.is_empty() {
        return None;
    }

    let total_frames = click_samples.len();
    let click_duration = Duration::from_secs_f64(total_frames as f64 / CLICK_SR as f64);
    let waveform_samples = Arc::new(click_samples.clone());
    let audio = DecodedAudio {
        samples: Arc::new(click_samples),
        waveform_samples,
        sample_rate: CLICK_SR,
        channels: 1,
        duration: click_duration,
        peaks: vec![],
    };

    match AudioOutput::new(&audio) {
        Ok(ao) => Some(ao),
        Err(e) => {
            error!(err = %e, "failed to open metronome audio output");
            None
        }
    }
}

fn sync_metronome_playback(
    metronome_output: &mut Option<AudioOutput>,
    metronome_enabled: bool,
    output: Option<&AudioOutput>,
    bpm: f64,
    beats_per_bar: u8,
    beat_offset_secs: f64,
    downbeat_phase: u8,
    tempo_sections: &[TempoSection],
    beat_times: &[f64],
    downbeat_times: &[f64],
    tempo_ratio: f64,
    duration: Duration,
) {
    if !metronome_enabled || bpm <= 0.0 || beats_per_bar == 0 || duration.is_zero() {
        *metronome_output = None;
        return;
    }

    let Some(main) = output else {
        *metronome_output = None;
        return;
    };

    if metronome_output.is_none() {
        *metronome_output = start_metronome(
            bpm,
            beats_per_bar,
            beat_offset_secs,
            downbeat_phase,
            tempo_sections,
            beat_times,
            downbeat_times,
            duration,
        );
    }

    if let Some(mo) = metronome_output.as_ref() {
        mo.set_time_ratio(tempo_ratio);
        mo.seek(main.position());
        mo.play();
    }
}

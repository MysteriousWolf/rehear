use std::path::PathBuf;
use std::time::{Duration, Instant};

use iced::widget::{button, column, container, pick_list, row, slider, text, text_input};
use iced::{Background, Color, Element, Length, Subscription, Task};
use rehear_core::{
    semitone_distance, Engine, EngineCommand, Key, LoopRegion, MusicalKey, PlaybackState, Scale,
    TransportStatus, ALL_KEYS, ALL_SCALES,
};
use tracing::{debug, info};

pub struct Rehear {
    engine: Engine,
    track_name: Option<String>,
    loading: bool,
    last_seek: Option<Instant>,

    search_query: String,
    source_key: Option<MusicalKey>,
    target_key: Option<MusicalKey>,
    /// Manual semitone shift in [-12, 12]. Auto-filled from key pair when both are set.
    semitone_shift: i32,
    /// Playback speed ratio: 1.0 = original, 0.75 = 75% speed, 2.0 = double speed.
    tempo_ratio: f64,

    loop_enabled: bool,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    loop_delay_ms: u32,

    count_in_enabled: bool,
    count_in_bars: u8,
    /// Normalized playback position in [0.0, 1.0].
    playback_pos: f64,
    transport: Option<TransportStatus>,
}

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

    // Search
    SearchQueryChanged(String),
    SearchSubmit,

    // Pitch controls
    SetSourceRoot(Key),
    SetSourceScale(Scale),
    SetTargetRoot(Key),
    SetTargetScale(Scale),
    /// Manual semitone override slider.
    SetSemitoneShift(i32),

    // Tempo controls
    SetTempoRatio(f64),

    // Loop
    SetLoopIn,
    SetLoopOut,
    ToggleLoop,
    SetLoopDelay(u32),
    ClearLoop,
    ToggleCountIn,
    SetCountInBars(u8),
}

impl Rehear {
    pub fn new() -> (Self, Task<Message>) {
        let engine = Engine::new();
        let state = Self {
            engine,
            track_name: None,
            loading: false,
            last_seek: None,
            search_query: String::new(),
            source_key: None,
            target_key: None,
            semitone_shift: 0,
            tempo_ratio: 1.0,
            loop_enabled: false,
            loop_in: None,
            loop_out: None,
            loop_delay_ms: 0,
            count_in_enabled: false,
            count_in_bars: 1,
            playback_pos: 0.0,
            transport: None,
        };
        (state, Task::none())
    }

    pub fn subscription(&self) -> Subscription<Message> {
        iced::time::every(Duration::from_millis(33)).map(|_| Message::StatusTick)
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
                self.track_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string);
                self.loading = true;
                self.transport = None;
                self.playback_pos = 0.0;
                info!(name = ?self.track_name, "file selected");
                self.engine.send(EngineCommand::LoadFile(path));
            }

            Message::FileDialogCancelled => {
                debug!("file dialog cancelled");
            }

            // -- 30 Hz status drain -----------------------------------------
            Message::StatusTick => {
                if let Some(status) = self.engine.drain_status() {
                    if self.loading && status.duration > Duration::ZERO {
                        self.loading = false;
                        let secs = status.duration.as_secs();
                        info!(
                            duration = format!("{}:{:02}", secs / 60, secs % 60),
                            "track ready"
                        );
                    }

                    let seeking = self
                        .last_seek
                        .map_or(false, |t| t.elapsed() < Duration::from_millis(100));
                    if !seeking && status.duration > Duration::ZERO {
                        self.playback_pos =
                            status.position.as_secs_f64() / status.duration.as_secs_f64();
                    }

                    self.transport = Some(status);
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
                        let pos =
                            Duration::from_secs_f64(norm * t.duration.as_secs_f64());
                        self.engine.send(EngineCommand::Seek(pos));
                    }
                }
            }

            // -- Search -----------------------------------------------------
            Message::SearchQueryChanged(q) => {
                self.search_query = q;
            }
            Message::SearchSubmit => {
                info!(query = %self.search_query, "search submitted");
            }

            // -- Pitch controls ---------------------------------------------
            Message::SetSourceRoot(root) => {
                let scale = self
                    .source_key
                    .map(|k| k.scale)
                    .unwrap_or(Scale::Major);
                self.source_key = Some(MusicalKey::new(root, scale));
                self.apply_key_shift();
            }
            Message::SetSourceScale(scale) => {
                let root = self
                    .source_key
                    .map(|k| k.root)
                    .unwrap_or(Key::C);
                self.source_key = Some(MusicalKey::new(root, scale));
                self.apply_key_shift();
            }
            Message::SetTargetRoot(root) => {
                let scale = self
                    .target_key
                    .map(|k| k.scale)
                    .unwrap_or(Scale::Major);
                self.target_key = Some(MusicalKey::new(root, scale));
                self.apply_key_shift();
            }
            Message::SetTargetScale(scale) => {
                let root = self
                    .target_key
                    .map(|k| k.root)
                    .unwrap_or(Key::C);
                self.target_key = Some(MusicalKey::new(root, scale));
                self.apply_key_shift();
            }

            Message::SetSemitoneShift(shift) => {
                debug!(shift, "manual semitone shift");
                self.semitone_shift = shift;
                self.engine
                    .send(EngineCommand::SetPitchShift(shift as i8));
            }

            // -- Tempo control ---------------------------------------------
            Message::SetTempoRatio(ratio) => {
                debug!(ratio, "tempo ratio changed");
                self.tempo_ratio = ratio;
                self.engine
                    .send(EngineCommand::SetTempoRatio(ratio));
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
            }
            Message::SetLoopDelay(ms) => {
                debug!(ms, "loop delay changed");
                self.loop_delay_ms = ms;
                self.engine
                    .send(EngineCommand::SetLoopDelay(Duration::from_millis(ms as u64)));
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
            }
            Message::SetCountInBars(bars) => {
                debug!(bars, "count-in bars changed");
                self.count_in_bars = bars;
            }
        }

        Task::none()
    }

    /// If both source and target keys are known, compute and apply the shift.
    fn apply_key_shift(&mut self) {
        if let (Some(src), Some(tgt)) = (self.source_key, self.target_key) {
            let shift = semitone_distance(&src, &tgt);
            info!(shift, src = %src, tgt = %tgt, "key-based pitch shift");
            self.semitone_shift = shift as i32;
            self.engine
                .send(EngineCommand::SetPitchShift(shift));
        }
    }

    /// Send the current loop region to the engine based on app state.
    /// Sends None when loop is disabled or either endpoint is missing.
    fn sync_loop_region(&mut self) {
        if !self.loop_enabled {
            self.engine.send(EngineCommand::SetLoopRegion(None));
            return;
        }
        match (self.loop_in, self.loop_out) {
            (Some(a), Some(b)) => {
                let (start, end) = if a <= b { (a, b) } else { (b, a) };
                info!(
                    start_secs = start.as_secs_f64(),
                    end_secs = end.as_secs_f64(),
                    "syncing loop region to engine"
                );
                self.engine
                    .send(EngineCommand::SetLoopRegion(Some(LoopRegion { start, end })));
            }
            _ => {
                self.engine.send(EngineCommand::SetLoopRegion(None));
            }
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let loaded = self.transport.is_some();

        // -- Top bar ---------------------------------------------------------
        let load_btn = if self.loading {
            button("Loading...")
        } else {
            button("Load File").on_press(Message::LoadFile)
        };
        let track_label = match (&self.track_name, self.loading) {
            (_, true) => "Loading...",
            (Some(n), false) => n.as_str(),
            (None, false) => "No file loaded",
        };
        let top_bar = row![load_btn, text(track_label)]
            .spacing(12)
            .align_y(iced::alignment::Vertical::Center);

        // -- Search bar ------------------------------------------------------
        let search_bar = row![
            text_input("Search YouTube or enter file path...", &self.search_query)
                .on_input(Message::SearchQueryChanged)
                .on_submit(Message::SearchSubmit)
                .width(Length::Fill),
            button("Search").on_press(Message::SearchSubmit),
        ]
        .spacing(8);

        // -- Waveform placeholder --------------------------------------------
        let waveform = container(text("[ waveform ]"))
            .width(Length::Fill)
            .height(100)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        // -- Timeline (position + seek slider) --------------------------------
        let pos_str = fmt_position(self.transport.as_ref());
        let seek = if loaded {
            slider(0.0..=1.0, self.playback_pos, Message::Seek).width(Length::Fill)
        } else {
            slider(0.0..=1.0, 0.0, |_| Message::Seek(0.0)).width(Length::Fill)
        };

        // Loop region indicator: thin colored bar aligned with the seek slider.
        let loop_bar = self.build_loop_bar();

        let timeline = column![
            row![text(pos_str).width(120), seek]
                .spacing(8)
                .align_y(iced::alignment::Vertical::Center),
            loop_bar,
        ]
        .spacing(2);

        // -- Transport controls ----------------------------------------------
        let is_playing = self
            .transport
            .as_ref()
            .map_or(false, |t| t.state == PlaybackState::Playing);
        let play_pause = if is_playing {
            button("Pause").on_press(Message::Pause)
        } else if loaded {
            button("Play").on_press(Message::Play)
        } else {
            button("Play")
        };
        let stop_btn = if loaded {
            button("Stop").on_press(Message::Stop)
        } else {
            button("Stop")
        };
        let transport = row![stop_btn, play_pause].spacing(8);

        // -- Pitch panel -----------------------------------------------------
        let auto_shift_label = match (self.source_key, self.target_key) {
            (Some(src), Some(tgt)) => {
                let d = semitone_distance(&src, &tgt);
                format!("Auto: {d:+} st")
            }
            _ => "Auto: --".into(),
        };

        let shift_label = if self.semitone_shift == 0 {
            "0 st".into()
        } else {
            format!("{:+} st", self.semitone_shift)
        };

        let pitch_panel = column![
            text("Pitch").size(14),
            row![
                text("Source:").width(55),
                pick_list(ALL_KEYS, self.source_key.map(|k| k.root), Message::SetSourceRoot)
                    .width(60),
                pick_list(ALL_SCALES, self.source_key.map(|k| k.scale), Message::SetSourceScale)
                    .width(70),
            ]
            .spacing(4),
            row![
                text("Target:").width(55),
                pick_list(ALL_KEYS, self.target_key.map(|k| k.root), Message::SetTargetRoot)
                    .width(60),
                pick_list(ALL_SCALES, self.target_key.map(|k| k.scale), Message::SetTargetScale)
                    .width(70),
            ]
            .spacing(4),
            text(auto_shift_label),
            row![
                text("Fine:").width(40),
                slider(-12..=12, self.semitone_shift, Message::SetSemitoneShift)
                    .width(Length::Fill),
                text(shift_label).width(45),
            ]
            .spacing(4),
        ]
        .spacing(5)
        .width(Length::Fill);

        // -- Tempo panel -----------------------------------------------------
        let tempo_pct = (self.tempo_ratio * 100.0).round() as u32;
        let tempo_panel = column![
            text("Tempo").size(14),
            row![
                slider(0.25..=2.0, self.tempo_ratio, Message::SetTempoRatio)
                    .step(0.01)
                    .width(Length::Fill),
                text(format!("{tempo_pct}%")).width(45),
            ]
            .spacing(4),
        ]
        .spacing(5)
        .width(Length::Fill);

        // -- Loop panel ------------------------------------------------------
        let loop_in_str = fmt_loop_time(self.loop_in);
        let loop_out_str = fmt_loop_time(self.loop_out);

        let loop_panel = column![
            text("Loop").size(14),
            row![
                button(if self.loop_enabled { "Loop: ON" } else { "Loop: OFF" })
                    .on_press(Message::ToggleLoop),
                button("Clear").on_press(Message::ClearLoop),
            ]
            .spacing(4),
            row![
                button("Set In").on_press(Message::SetLoopIn),
                text(loop_in_str).width(Length::Fill),
            ]
            .spacing(4)
            .align_y(iced::alignment::Vertical::Center),
            row![
                button("Set Out").on_press(Message::SetLoopOut),
                text(loop_out_str).width(Length::Fill),
            ]
            .spacing(4)
            .align_y(iced::alignment::Vertical::Center),
            row![
                text("Delay:").width(45),
                slider(0u32..=5000u32, self.loop_delay_ms, Message::SetLoopDelay)
                    .step(100u32)
                    .width(Length::Fill),
                text(format!("{} ms", self.loop_delay_ms)).width(55),
            ]
            .spacing(4),
        ]
        .spacing(5)
        .width(Length::Fill);

        // -- Count-in panel --------------------------------------------------
        let count_panel = column![
            text("Count-in").size(14),
            button(if self.count_in_enabled { "Count-in: ON" } else { "Count-in: OFF" })
                .on_press(Message::ToggleCountIn),
            text(format!("Bars: {}", self.count_in_bars)),
        ]
        .spacing(5)
        .width(Length::Fill);

        let bottom_row = row![pitch_panel, tempo_panel, loop_panel, count_panel].spacing(16);

        container(
            column![top_bar, search_bar, waveform, timeline, transport, bottom_row,]
                .spacing(12),
        )
        .padding(16)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    /// Build a thin loop-region indicator bar sized to match the seek slider.
    /// Returns an empty row when no loop region is defined or no track is loaded.
    fn build_loop_bar(&self) -> Element<'_, Message> {
        let dur = match self.transport.as_ref().filter(|t| t.duration > Duration::ZERO) {
            Some(t) => t.duration.as_secs_f64(),
            None => return row![].width(Length::Fill).into(),
        };

        let (lo, hi) = match (self.loop_in, self.loop_out) {
            (Some(a), Some(b)) => {
                let a = a.as_secs_f64() / dur;
                let b = b.as_secs_f64() / dur;
                if a <= b { (a, b) } else { (b, a) }
            }
            _ => return row![].width(Length::Fill).into(),
        };

        // Convert normalized positions to FillPortion integers (out of 10000).
        let total: u16 = 10000;
        let left = (lo.clamp(0.0, 1.0) * total as f64) as u16;
        let right_start = (hi.clamp(0.0, 1.0) * total as f64) as u16;
        let mid = right_start.saturating_sub(left).max(1);
        let right = total.saturating_sub(left.saturating_add(mid));

        // The seek slider has ~128px label offset on the left (text width(120) + spacing 8).
        // Replicate that offset so the bar aligns under the slider track.
        let bar = row![
            container(text(""))
                .width(Length::FillPortion(left))
                .height(Length::Fixed(4.0)),
            container(text(""))
                .width(Length::FillPortion(mid))
                .height(Length::Fixed(4.0))
                .style(|_theme: &iced::Theme| iced::widget::container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.2, 0.6, 1.0, 0.55))),
                    ..Default::default()
                }),
            container(text(""))
                .width(Length::FillPortion(right))
                .height(Length::Fixed(4.0)),
        ]
        .width(Length::Fill);

        row![
            // Offset matching the position label width + spacing in the timeline row
            container(text("")).width(Length::Fixed(128.0)),
            bar,
        ]
        .into()
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn fmt_position(transport: Option<&TransportStatus>) -> String {
    match transport {
        None => "--:-- / --:--".into(),
        Some(t) => {
            let p = t.position.as_secs();
            let d = t.duration.as_secs();
            format!("{}:{:02} / {}:{:02}", p / 60, p % 60, d / 60, d % 60)
        }
    }
}

/// Format a loop in/out point as M:SS.mmm, or "--:--.---" if unset.
fn fmt_loop_time(t: Option<Duration>) -> String {
    match t {
        None => "--:--.---".into(),
        Some(d) => {
            let total_ms = d.as_millis();
            let mins = total_ms / 60000;
            let secs = (total_ms % 60000) / 1000;
            let ms = total_ms % 1000;
            format!("{mins}:{secs:02}.{ms:03}")
        }
    }
}

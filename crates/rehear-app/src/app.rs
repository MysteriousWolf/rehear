use std::path::PathBuf;
use std::time::{Duration, Instant};

use iced::widget::{button, column, container, row, slider, text, text_input};
use iced::{Element, Length, Subscription, Task};
use rehear_core::{Engine, EngineCommand, MusicalKey, PlaybackState, TransportStatus};
use tracing::{debug, info};

pub struct Rehear {
    engine: Engine,
    track_name: Option<String>,
    /// True while the engine is decoding the last requested file.
    loading: bool,
    /// Wall-clock time of the last Seek command, used to suppress
    /// position tick updates during the round-trip to the engine.
    last_seek: Option<Instant>,

    search_query: String,
    source_key: Option<MusicalKey>,
    target_key: Option<MusicalKey>,
    target_bpm: f64,
    loop_enabled: bool,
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

    // Future: pitch / tempo / loop panels
    SetSourceKey(MusicalKey),
    SetTargetKey(MusicalKey),
    SetTargetBpm(f64),
    SetLoopIn,
    SetLoopOut,
    ToggleLoop,
    SetLoopDelay(u32),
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
            target_bpm: 120.0,
            loop_enabled: false,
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
                    // Mark as ready once the engine reports a non-zero duration.
                    if self.loading && status.duration > Duration::ZERO {
                        self.loading = false;
                        let secs = status.duration.as_secs();
                        info!(
                            duration = format!("{}:{:02}", secs / 60, secs % 60),
                            "track ready"
                        );
                    }

                    // Update slider position from the engine, but suppress
                    // updates for 100 ms after a seek to avoid snap-back.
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
                        let pos = Duration::from_secs_f64(norm * t.duration.as_secs_f64());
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

            // -- Pitch / tempo / loop (stubbed) ------------------------------
            Message::SetSourceKey(key) => {
                debug!(?key, "source key changed");
                self.source_key = Some(key);
            }

            Message::SetTargetKey(key) => {
                debug!(?key, "target key changed");
                self.target_key = Some(key);
            }

            Message::SetTargetBpm(bpm) => {
                debug!(bpm, "target BPM changed");
                self.target_bpm = bpm;
            }

            Message::SetLoopIn => {
                debug!("loop in point set");
            }

            Message::SetLoopOut => {
                debug!("loop out point set");
            }

            Message::ToggleLoop => {
                self.loop_enabled = !self.loop_enabled;
                debug!(enabled = self.loop_enabled, "loop toggled");
            }

            Message::SetLoopDelay(ms) => {
                debug!(ms, "loop delay changed");
                self.loop_delay_ms = ms;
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

    pub fn view(&self) -> Element<'_, Message> {
        let loaded = self.transport.is_some();

        // -- Top bar: load button + track info --------------------------------
        let load_btn = if self.loading {
            button("Loading...")
        } else {
            button("Load File").on_press(Message::LoadFile)
        };

        let track_label = match (&self.track_name, self.loading) {
            (_, true) => "Loading...",
            (Some(name), false) => name.as_str(),
            (None, false) => "No file loaded",
        };

        let top_bar = row![load_btn, text(track_label),]
            .spacing(12)
            .align_y(iced::alignment::Vertical::Center);

        // -- Search bar -------------------------------------------------------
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
            .height(120)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        // -- Position display -----------------------------------------------
        let pos_str = fmt_position(self.transport.as_ref());
        let pos_display = text(pos_str);

        // -- Seek slider -----------------------------------------------------
        let seek = if loaded {
            slider(0.0..=1.0, self.playback_pos, Message::Seek).width(Length::Fill)
        } else {
            slider(0.0..=1.0, 0.0, |_| Message::Seek(0.0)).width(Length::Fill)
        };

        // -- Transport controls ---------------------------------------------
        let is_playing = self
            .transport
            .as_ref()
            .map_or(false, |t| t.state == PlaybackState::Playing);

        let play_pause_btn = if is_playing {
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

        let transport_controls = row![stop_btn, play_pause_btn,]
            .spacing(8)
            .align_y(iced::alignment::Vertical::Center);

        let timeline = row![pos_display, seek].spacing(8);

        // -- Pitch panel ----------------------------------------------------
        let pitch_panel = column![
            text("Pitch"),
            text(format!(
                "Source: {}",
                self.source_key
                    .map(|k| format!("{:?} {:?}", k.root, k.scale))
                    .unwrap_or_else(|| "None".into())
            )),
            text(format!(
                "Target: {}",
                self.target_key
                    .map(|k| format!("{:?} {:?}", k.root, k.scale))
                    .unwrap_or_else(|| "None".into())
            )),
        ]
        .spacing(6)
        .width(Length::Fill);

        // -- Tempo panel ----------------------------------------------------
        let tempo_panel = column![
            text("Tempo"),
            text(format!("Target BPM: {:.1}", self.target_bpm)),
        ]
        .spacing(6)
        .width(Length::Fill);

        // -- Loop panel -----------------------------------------------------
        let loop_label = if self.loop_enabled {
            "Loop: ON"
        } else {
            "Loop: OFF"
        };
        let loop_panel = column![
            text("Loop"),
            button(loop_label).on_press(Message::ToggleLoop),
            row![
                button("[").on_press(Message::SetLoopIn),
                button("]").on_press(Message::SetLoopOut),
            ]
            .spacing(4),
            text(format!("Delay: {} ms", self.loop_delay_ms)),
        ]
        .spacing(6)
        .width(Length::Fill);

        // -- Count-in panel -------------------------------------------------
        let count_label = if self.count_in_enabled {
            "Count-in: ON"
        } else {
            "Count-in: OFF"
        };
        let count_panel = column![
            text("Count-in"),
            button(count_label).on_press(Message::ToggleCountIn),
            text(format!("Bars: {}", self.count_in_bars)),
        ]
        .spacing(6)
        .width(Length::Fill);

        let bottom_row = row![pitch_panel, tempo_panel, loop_panel, count_panel].spacing(16);

        container(
            column![
                top_bar,
                search_bar,
                waveform,
                timeline,
                transport_controls,
                bottom_row,
            ]
            .spacing(12),
        )
        .padding(16)
        .width(Length::Fill)
        .height(Length::Fill)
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

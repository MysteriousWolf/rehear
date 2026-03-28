use iced::widget::{button, column, container, row, slider, text, text_input};
use iced::{Element, Length, Task};
use rehear_core::{MusicalKey, TransportStatus};

pub struct Rehear {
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
    SearchQueryChanged(String),
    SearchSubmit,
    Play,
    Pause,
    Stop,
    /// Seek to a normalized position in [0.0, 1.0].
    Seek(f64),
    SetSourceKey(MusicalKey),
    SetTargetKey(MusicalKey),
    SetTargetBpm(f64),
    SetLoopIn,
    SetLoopOut,
    ToggleLoop,
    SetLoopDelay(u32),
    ToggleCountIn,
    SetCountInBars(u8),
    PositionTick(TransportStatus),
}

impl Rehear {
    pub fn new() -> (Self, Task<Message>) {
        let state = Self {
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

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SearchQueryChanged(q) => {
                self.search_query = q;
            }
            Message::SearchSubmit => {
                tracing::info!(query = %self.search_query, "search submitted");
            }
            Message::Play => {
                tracing::debug!("play");
            }
            Message::Pause => {
                tracing::debug!("pause");
            }
            Message::Stop => {
                tracing::debug!("stop");
            }
            Message::Seek(pos) => {
                self.playback_pos = pos;
            }
            Message::SetSourceKey(key) => {
                self.source_key = Some(key);
            }
            Message::SetTargetKey(key) => {
                self.target_key = Some(key);
            }
            Message::SetTargetBpm(bpm) => {
                self.target_bpm = bpm;
            }
            Message::SetLoopIn => {
                tracing::debug!("loop in set");
            }
            Message::SetLoopOut => {
                tracing::debug!("loop out set");
            }
            Message::ToggleLoop => {
                self.loop_enabled = !self.loop_enabled;
            }
            Message::SetLoopDelay(ms) => {
                self.loop_delay_ms = ms;
            }
            Message::ToggleCountIn => {
                self.count_in_enabled = !self.count_in_enabled;
            }
            Message::SetCountInBars(bars) => {
                self.count_in_bars = bars;
            }
            Message::PositionTick(status) => {
                self.transport = Some(status);
            }
        }
        Task::none()
    }

    pub fn view(&self) -> Element<'_, Message> {
        // Search bar
        let search_bar = row![
            text_input("Search YouTube or enter file path...", &self.search_query)
                .on_input(Message::SearchQueryChanged)
                .on_submit(Message::SearchSubmit)
                .width(Length::Fill),
            button("Search").on_press(Message::SearchSubmit),
        ]
        .spacing(8);

        // Waveform placeholder
        let waveform = container(text("[ waveform ]"))
            .width(Length::Fill)
            .height(120)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        // Seek slider
        let seek = slider(0.0..=1.0, self.playback_pos, Message::Seek)
            .width(Length::Fill);

        // Transport controls
        let transport_controls = row![
            button("Stop").on_press(Message::Stop),
            button("Pause").on_press(Message::Pause),
            button("Play").on_press(Message::Play),
        ]
        .spacing(8);

        // Pitch panel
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

        // Tempo panel
        let tempo_panel = column![
            text("Tempo"),
            text(format!("Target BPM: {:.1}", self.target_bpm)),
        ]
        .spacing(6)
        .width(Length::Fill);

        // Loop panel
        let loop_label = if self.loop_enabled { "Loop: ON" } else { "Loop: OFF" };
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

        // Count-in panel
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
            column![search_bar, waveform, seek, transport_controls, bottom_row].spacing(12),
        )
        .padding(16)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

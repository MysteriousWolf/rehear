//! Waveform canvas widgets.
//!
//! Two public constructors:
//!   - `detail(...)` -- zoomable waveform with beat grid and scrubbing
//!   - `overview(...)` -- full-song progress bar with viewport indicator
//!
//! Detail interactions:
//!   - Click+drag      -> scrub audio (pause on down, seek on move, resume on up)
//!   - Shift+click     -> set loop-in point
//!   - Alt+click       -> set loop-out point
//!   - Scroll wheel    -> zoom (centered on cursor position)
//!
//! Overview interactions:
//!   - Click           -> seek to that position

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::theme;
use iced::alignment;
use iced::keyboard;
use iced::mouse;
use iced::widget::Action;
use iced::widget::canvas::{Cache, Frame, Geometry, Path, Program, Stroke, Text};
use iced::widget::text;
use iced::{Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme};
use rehear_core::TempoSection;

#[derive(Debug, Clone, Copy)]
pub struct WaveformPalette {
    pub background: Color,
    pub filled: Color,
    pub unfilled: Color,
    pub loop_region: Color,
    pub marker: Color,
    pub cursor: Color,
}

impl WaveformPalette {
    pub fn from_accent(accent: theme::AccentPalette) -> Self {
        Self {
            background: theme::BG,
            filled: accent.waveform_played(),
            unfilled: accent.waveform_unfilled(),
            loop_region: Color {
                a: 0.18,
                ..accent.secondary
            },
            marker: accent.secondary,
            cursor: Color {
                a: 0.92,
                ..accent.playback_cursor()
            },
        }
    }

    fn viewport_fill(self) -> Color {
        Color {
            a: 0.08,
            ..self.filled
        }
    }

    fn viewport_border(self) -> Color {
        Color {
            a: 0.30,
            ..self.cursor
        }
    }

    fn cursor_glow(self) -> Color {
        Color {
            a: 0.12,
            ..self.cursor
        }
    }
}

const HOVER: Color = Color {
    r: 1.00,
    g: 1.00,
    b: 1.00,
    a: 0.18,
};
/// Beat grid subdivision line.
const BEAT_LINE: Color = Color {
    r: 1.00,
    g: 1.00,
    b: 1.00,
    a: 0.07,
};
/// Bar (every 4th beat) line.
const BAR_LINE: Color = Color {
    r: 1.00,
    g: 1.00,
    b: 1.00,
    a: 0.20,
};
/// Tempo section change marker.
const TEMPO_CHANGE_LINE: Color = Color {
    r: 1.00,
    g: 0.72,
    b: 0.20,
    a: 0.90,
};
const TEMPO_CHANGE_TEXT: Color = Color {
    r: 1.00,
    g: 0.72,
    b: 0.20,
    a: 0.85,
};

const OVERVIEW_HEIGHT: f32 = 24.0;
const DETAIL_INSET_Y: f32 = 2.0;
const OVERVIEW_INSET_Y: f32 = 3.0;
const GLOW_CURSOR_WIDTH: f32 = 3.0;
const MAX_WAVEFORM_ZOOM: f64 = 16384.0;
const DETAIL_DENSE_BAR_MODE_SAMPLES_PER_PX: f64 = 320.0;
const DETAIL_LINE_MODE_SAMPLES_PER_PX: f64 = 96.0;
const DETAIL_DOT_MODE_SAMPLES_PER_PX: f64 = 8.0;
const SAMPLE_DOT_RADIUS: f32 = 1.65;

// Minimum pixels-per-beat below which the beat grid is hidden.
const MIN_PX_PER_BEAT: f64 = 8.0;

// ---------------------------------------------------------------------------
// Public: detail waveform
// ---------------------------------------------------------------------------

/// Build a zoomable waveform element with beat grid and scrubbing support.
#[allow(clippy::too_many_arguments)]
pub fn detail<M: Clone + 'static>(
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    samples: Option<Arc<Vec<f32>>>,
    palette: WaveformPalette,
    duration: Duration,
    position: Duration,
    hover: Option<f64>,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    zoom: f64,
    offset_norm: f64,
    bpm: Option<f64>,
    tempo_ratio: f64,
    beat_offset_secs: f64,
    beats_per_bar: u8,
    downbeat_phase: u8,
    beat_times: Arc<Vec<f64>>,
    downbeat_times: Arc<Vec<f64>>,
    tempo_sections: Arc<Vec<TempoSection>>,
    on_loop_in: fn(f64) -> M,
    on_loop_out: fn(f64) -> M,
    on_hover: fn(Option<f64>) -> M,
    on_view_changed: fn(f64, f64) -> M,
    on_scrub_start: fn(Duration) -> M,
    on_scrub_move: fn(Duration) -> M,
    scrub_end_msg: M,
) -> Element<'static, M> {
    iced::widget::canvas(DetailProgram {
        peaks,
        samples,
        palette,
        duration,
        position,
        hover,
        loop_in,
        loop_out,
        zoom,
        offset_norm,
        bpm,
        tempo_ratio,
        beat_offset_secs,
        beats_per_bar,
        downbeat_phase,
        beat_times,
        downbeat_times,
        tempo_sections,
        on_loop_in,
        on_loop_out,
        on_hover,
        on_view_changed,
        on_scrub_start,
        on_scrub_move,
        scrub_end_msg,
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

// ---------------------------------------------------------------------------
// Public: overview bar
// ---------------------------------------------------------------------------

/// Build a full-song progress bar element with viewport indicator.
#[allow(clippy::too_many_arguments)]
pub fn overview<M: Clone + 'static>(
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    palette: WaveformPalette,
    duration: Duration,
    position: Duration,
    hover: Option<f64>,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    zoom: f64,
    offset_norm: f64,
    on_seek: fn(f64) -> M,
    on_hover: fn(Option<f64>) -> M,
    on_view_changed: fn(f64, f64) -> M,
) -> Element<'static, M> {
    iced::widget::canvas(OverviewProgram {
        peaks,
        palette,
        duration,
        position,
        hover,
        loop_in,
        loop_out,
        zoom,
        offset_norm,
        on_seek,
        on_hover,
        on_view_changed,
    })
    .width(Length::Fill)
    .height(Length::Fixed(OVERVIEW_HEIGHT))
    .into()
}

// ---------------------------------------------------------------------------
// Detail: Program struct
// ---------------------------------------------------------------------------

struct DetailProgram<M> {
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    samples: Option<Arc<Vec<f32>>>,
    palette: WaveformPalette,
    duration: Duration,
    position: Duration,
    hover: Option<f64>,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    zoom: f64,
    offset_norm: f64,
    bpm: Option<f64>,
    tempo_ratio: f64,
    beat_offset_secs: f64,
    beats_per_bar: u8,
    downbeat_phase: u8,
    beat_times: Arc<Vec<f64>>,
    downbeat_times: Arc<Vec<f64>>,
    tempo_sections: Arc<Vec<TempoSection>>,
    on_loop_in: fn(f64) -> M,
    on_loop_out: fn(f64) -> M,
    on_hover: fn(Option<f64>) -> M,
    on_view_changed: fn(f64, f64) -> M,
    on_scrub_start: fn(Duration) -> M,
    on_scrub_move: fn(Duration) -> M,
    scrub_end_msg: M,
}

// ---------------------------------------------------------------------------
// Detail: canvas state
// ---------------------------------------------------------------------------

pub struct DetailState {
    modifiers: keyboard::Modifiers,
    hover_norm: Option<f64>,
    last_hover_norm: Option<f64>,
    is_scrubbing: bool,
    waveform_cache: RefCell<Cache>,
    last_peaks_ptr: usize,
    last_samples_ptr: usize,
    last_loop_in: Option<Duration>,
    last_loop_out: Option<Duration>,
    last_size: Option<Size>,
    last_zoom: f64,
    last_offset_norm: f64,
    last_position: Option<Duration>,
    last_bpm: Option<f64>,
    last_tempo_ratio: f64,
    last_beat_offset_secs: f64,
    last_beats_per_bar: u8,
    last_downbeat_phase: u8,
    last_beat_times_ptr: usize,
    last_downbeat_times_ptr: usize,
    last_tempo_sections_ptr: usize,
}

impl Default for DetailState {
    fn default() -> Self {
        Self {
            modifiers: keyboard::Modifiers::default(),
            hover_norm: None,
            last_hover_norm: None,
            is_scrubbing: false,
            waveform_cache: RefCell::new(Cache::default()),
            last_peaks_ptr: 0,
            last_samples_ptr: 0,
            last_loop_in: None,
            last_loop_out: None,
            last_size: None,
            last_zoom: 1.0,
            last_offset_norm: 0.0,
            last_position: None,
            last_bpm: None,
            last_tempo_ratio: 1.0,
            last_beat_offset_secs: 0.0,
            last_beats_per_bar: 4,
            last_downbeat_phase: 0,
            last_beat_times_ptr: 0,
            last_downbeat_times_ptr: 0,
            last_tempo_sections_ptr: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Detail: Program impl
// ---------------------------------------------------------------------------

impl<M: Clone + 'static> Program<M> for DetailProgram<M> {
    type State = DetailState;

    fn draw(
        &self,
        state: &DetailState,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let size = bounds.size();

        // Invalidate the static cache when any waveform-layer dependency changes.
        {
            let peaks_ptr = self.peaks.as_ref().map_or(0, |p| Arc::as_ptr(p) as usize);
            let samples_ptr = self.samples.as_ref().map_or(0, |s| Arc::as_ptr(s) as usize);
            let changed = peaks_ptr != state.last_peaks_ptr
                || samples_ptr != state.last_samples_ptr
                || state.last_loop_in != self.loop_in
                || state.last_loop_out != self.loop_out
                || state.last_size != Some(size)
                || (state.last_zoom - self.zoom).abs() > 1e-9
                || (state.last_offset_norm - self.offset_norm).abs() > 1e-9
                || state.last_position != Some(self.position)
                || state.last_bpm != self.bpm
                || (state.last_tempo_ratio - self.tempo_ratio).abs() > 1e-9
                || (state.last_beat_offset_secs - self.beat_offset_secs).abs() > 1e-9
                || state.last_beats_per_bar != self.beats_per_bar
                || state.last_downbeat_phase != self.downbeat_phase
                || state.last_beat_times_ptr != Arc::as_ptr(&self.beat_times) as usize
                || state.last_downbeat_times_ptr != Arc::as_ptr(&self.downbeat_times) as usize
                || state.last_tempo_sections_ptr != Arc::as_ptr(&self.tempo_sections) as usize;
            if changed {
                state.waveform_cache.borrow_mut().clear();
                unsafe {
                    let s = state as *const DetailState as *mut DetailState;
                    (*s).last_peaks_ptr = peaks_ptr;
                    (*s).last_samples_ptr = samples_ptr;
                    (*s).last_loop_in = self.loop_in;
                    (*s).last_loop_out = self.loop_out;
                    (*s).last_size = Some(size);
                    (*s).last_zoom = self.zoom;
                    (*s).last_offset_norm = self.offset_norm;
                    (*s).last_position = Some(self.position);
                    (*s).last_bpm = self.bpm;
                    (*s).last_tempo_ratio = self.tempo_ratio;
                    (*s).last_beat_offset_secs = self.beat_offset_secs;
                    (*s).last_beats_per_bar = self.beats_per_bar;
                    (*s).last_downbeat_phase = self.downbeat_phase;
                    (*s).last_beat_times_ptr = Arc::as_ptr(&self.beat_times) as usize;
                    (*s).last_downbeat_times_ptr = Arc::as_ptr(&self.downbeat_times) as usize;
                    (*s).last_tempo_sections_ptr = Arc::as_ptr(&self.tempo_sections) as usize;
                }
            }
        }

        // Layer 0: static waveform + beat grid + loop markers (cached).
        let waveform = state
            .waveform_cache
            .borrow_mut()
            .draw(renderer, size, |frame| {
                draw_background(frame, size, self.palette);
                if let Some(ref peaks) = self.peaks {
                    draw_detail_waveform(
                        frame,
                        size,
                        peaks,
                        self.samples.as_deref().map(Vec::as_slice),
                        self.palette,
                        self.position,
                        self.loop_in,
                        self.loop_out,
                        self.duration,
                        self.zoom,
                        self.offset_norm,
                    );
                } else {
                    draw_empty(frame, size, self.palette);
                }
                draw_beat_grid(
                    frame,
                    size,
                    self.bpm,
                    self.tempo_ratio,
                    self.duration,
                    self.zoom,
                    self.offset_norm,
                    self.beat_offset_secs,
                    self.beats_per_bar,
                    self.downbeat_phase,
                    self.beat_times.as_slice(),
                    self.downbeat_times.as_slice(),
                );
                draw_tempo_sections(
                    frame,
                    size,
                    self.duration,
                    self.zoom,
                    self.offset_norm,
                    self.tempo_sections.as_slice(),
                );
                draw_loop_markers_zoomed(
                    frame,
                    size,
                    self.palette,
                    self.loop_in,
                    self.loop_out,
                    self.duration,
                    self.zoom,
                    self.offset_norm,
                );
            });

        // Layer 1: dynamic cursor + hover (never cached).
        let mut overlay = Frame::new(renderer, size);
        draw_cursor_zoomed(
            &mut overlay,
            size,
            self.palette,
            self.position,
            self.duration,
            self.zoom,
            self.offset_norm,
        );

        let shared_hover = self.hover.and_then(|track_norm| {
            let vp_norm = (track_norm - self.offset_norm) * self.zoom;
            (0.0..=1.0).contains(&vp_norm).then_some(vp_norm)
        });
        if let Some(norm) = state.hover_norm.or(shared_hover) {
            let x = (norm.clamp(0.0, 1.0) as f32) * size.width;
            overlay.stroke(
                &vline(x, size.height),
                Stroke::default().with_color(HOVER).with_width(1.0),
            );
        }

        vec![waveform, overlay.into_geometry()]
    }

    fn update(
        &self,
        state: &mut DetailState,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                state.modifiers = *m;
            }

            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    let viewport_norm = (pos.x / bounds.width).clamp(0.0, 1.0) as f64;
                    let track_norm = (self.offset_norm + viewport_norm / self.zoom).clamp(0.0, 1.0);

                    if state.modifiers.shift() {
                        return Some(Action::publish((self.on_loop_in)(track_norm)));
                    } else if state.modifiers.alt() {
                        return Some(Action::publish((self.on_loop_out)(track_norm)));
                    } else {
                        state.is_scrubbing = true;
                        let pos_dur =
                            Duration::from_secs_f64(track_norm * self.duration.as_secs_f64());
                        return Some(Action::publish((self.on_scrub_start)(pos_dur)));
                    }
                }
            }

            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.is_scrubbing {
                    state.is_scrubbing = false;
                    return Some(Action::publish(self.scrub_end_msg.clone()));
                }
            }

            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // Compute cursor x relative to widget bounds (clamped, works outside bounds too).
                let rel_x = if let Some(pos) = cursor.position_in(bounds) {
                    Some(pos.x)
                } else {
                    cursor
                        .position()
                        .map(|p| (p.x - bounds.x).clamp(0.0, bounds.width))
                };

                if state.is_scrubbing {
                    if let Some(x) = rel_x {
                        let viewport_norm = (x / bounds.width).clamp(0.0, 1.0) as f64;
                        let track_norm =
                            (self.offset_norm + viewport_norm / self.zoom).clamp(0.0, 1.0);
                        let dur = Duration::from_secs_f64(track_norm * self.duration.as_secs_f64());
                        return Some(Action::publish((self.on_scrub_move)(dur)));
                    }
                    return None;
                }

                // Hover tooltip (only inside bounds).
                let norm = cursor
                    .position_in(bounds)
                    .map(|p| (p.x / bounds.width).clamp(0.0, 1.0) as f64);
                state.hover_norm = norm;
                if norm != state.last_hover_norm {
                    state.last_hover_norm = norm;
                    if let Some(norm) = norm {
                        let hover_norm = (self.offset_norm + norm / self.zoom).clamp(0.0, 1.0);
                        return Some(Action::publish((self.on_hover)(Some(hover_norm))));
                    }
                }
            }

            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hover_norm.is_some() {
                    state.hover_norm = None;
                    state.last_hover_norm = None;
                    return Some(Action::publish((self.on_hover)(None)));
                }
            }

            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if !cursor.is_over(bounds) {
                    return None;
                }
                let scroll_y = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y as f64,
                    mouse::ScrollDelta::Pixels { y, .. } => *y as f64 / 30.0,
                };
                if scroll_y.abs() < 1e-9 {
                    return None;
                }
                // Positive y = scroll up = zoom in.
                let factor = if scroll_y > 0.0 {
                    1.0 + scroll_y * 0.20
                } else {
                    1.0 / (1.0 - scroll_y * 0.20)
                };
                let new_zoom = (self.zoom * factor).clamp(1.0, MAX_WAVEFORM_ZOOM);

                // Keep the point under the cursor fixed in track space.
                let cx = cursor
                    .position_in(bounds)
                    .map(|p| p.x)
                    .unwrap_or(bounds.width / 2.0) as f64;
                let cursor_vp_norm = cx / bounds.width as f64;
                let cursor_track_norm = self.offset_norm + cursor_vp_norm / self.zoom;
                let new_offset = (cursor_track_norm - cursor_vp_norm / new_zoom)
                    .clamp(0.0, (1.0 - 1.0 / new_zoom).max(0.0));

                return Some(Action::publish((self.on_view_changed)(
                    new_zoom, new_offset,
                )));
            }

            _ => {}
        }

        None
    }

    fn mouse_interaction(
        &self,
        state: &DetailState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.is_scrubbing {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Overview: Program struct
// ---------------------------------------------------------------------------

struct OverviewProgram<M> {
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    palette: WaveformPalette,
    duration: Duration,
    position: Duration,
    hover: Option<f64>,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    zoom: f64,
    offset_norm: f64,
    on_seek: fn(f64) -> M,
    on_hover: fn(Option<f64>) -> M,
    on_view_changed: fn(f64, f64) -> M,
}

// ---------------------------------------------------------------------------
// Overview: canvas state
// ---------------------------------------------------------------------------

pub struct OverviewState {
    waveform_cache: RefCell<Cache>,
    last_peaks_ptr: usize,
    last_loop_in: Option<Duration>,
    last_loop_out: Option<Duration>,
    last_size: Option<Size>,
    last_position: Option<Duration>,
    hover_norm: Option<f64>,
    drag_anchor_norm: Option<f64>,
    drag_current_norm: Option<f64>,
    drag_viewport_start_offset: Option<f64>,
    last_click_at: Option<Instant>,
}

impl Default for OverviewState {
    fn default() -> Self {
        Self {
            waveform_cache: RefCell::new(Cache::default()),
            last_peaks_ptr: 0,
            last_loop_in: None,
            last_loop_out: None,
            last_size: None,
            last_position: None,
            hover_norm: None,
            drag_anchor_norm: None,
            drag_current_norm: None,
            drag_viewport_start_offset: None,
            last_click_at: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Overview: Program impl
// ---------------------------------------------------------------------------

impl<M: Clone + 'static> Program<M> for OverviewProgram<M> {
    type State = OverviewState;

    fn draw(
        &self,
        state: &OverviewState,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let size = bounds.size();

        // Invalidate static cache when peaks/loop/size changes.
        {
            let peaks_ptr = self.peaks.as_ref().map_or(0, |p| Arc::as_ptr(p) as usize);
            let changed = peaks_ptr != state.last_peaks_ptr
                || state.last_loop_in != self.loop_in
                || state.last_loop_out != self.loop_out
                || state.last_size != Some(size)
                || state.last_position != Some(self.position);
            if changed {
                state.waveform_cache.borrow_mut().clear();
                unsafe {
                    let s = state as *const OverviewState as *mut OverviewState;
                    (*s).last_peaks_ptr = peaks_ptr;
                    (*s).last_loop_in = self.loop_in;
                    (*s).last_loop_out = self.loop_out;
                    (*s).last_size = Some(size);
                    (*s).last_position = Some(self.position);
                }
            }
        }

        // Layer 0: static peaks + loop region (cached).
        let waveform = state
            .waveform_cache
            .borrow_mut()
            .draw(renderer, size, |frame| {
                draw_background(frame, size, self.palette);
                if let Some(ref peaks) = self.peaks {
                    draw_bars(
                        frame,
                        size,
                        peaks,
                        self.palette,
                        self.position,
                        self.loop_in,
                        self.loop_out,
                        self.duration,
                    );
                } else {
                    draw_empty(frame, size, self.palette);
                }
            });

        // Layer 1: dynamic viewport indicator + cursor (not cached).
        let mut overlay = Frame::new(renderer, size);

        // Draw viewport window when zoomed in.
        if self.zoom > 1.0 + 1e-6 {
            let vp_x = self.offset_norm as f32 * size.width;
            let vp_w = (size.width / self.zoom as f32).max(2.0);
            overlay.fill_rectangle(
                Point::new(vp_x, 0.0),
                Size::new(vp_w, size.height),
                self.palette.viewport_fill(),
            );
            let border_path = Path::new(|b| {
                b.rectangle(Point::new(vp_x, 0.0), Size::new(vp_w, size.height));
            });
            overlay.stroke(
                &border_path,
                Stroke::default()
                    .with_color(self.palette.viewport_border())
                    .with_width(1.0),
            );
        }

        draw_cursor(
            &mut overlay,
            size,
            self.palette,
            self.position,
            self.duration,
        );

        let shared_hover = self.hover.map(|track_norm| track_norm.clamp(0.0, 1.0));
        if let Some(norm) = state.hover_norm.or(shared_hover) {
            let x = norm as f32 * size.width;
            overlay.stroke(
                &vline(x, size.height),
                Stroke::default()
                    .with_color(Color {
                        a: 0.20,
                        ..self.palette.cursor
                    })
                    .with_width(1.0),
            );
        }

        if state.drag_viewport_start_offset.is_none()
            && let (Some(anchor), Some(current)) = (state.drag_anchor_norm, state.drag_current_norm)
        {
            let lo = anchor.min(current) as f32;
            let hi = anchor.max(current) as f32;
            let start_x = lo * size.width;
            let width = ((hi - lo) * size.width).max(1.0);
            overlay.fill_rectangle(
                Point::new(start_x, 0.0),
                Size::new(width, size.height),
                Color {
                    a: 0.12,
                    ..self.palette.cursor
                },
            );
            let path = Path::new(|b| {
                b.rectangle(Point::new(start_x, 0.0), Size::new(width, size.height));
            });
            overlay.stroke(
                &path,
                Stroke::default()
                    .with_color(Color {
                        a: 0.28,
                        ..self.palette.cursor
                    })
                    .with_width(1.0),
            );
        }

        vec![waveform, overlay.into_geometry()]
    }

    fn update(
        &self,
        state: &mut OverviewState,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    let norm = (pos.x / bounds.width).clamp(0.0, 1.0) as f64;
                    let now = Instant::now();
                    let in_viewport = self.zoom > 1.0 + 1e-6
                        && norm >= self.offset_norm
                        && norm <= self.offset_norm + 1.0 / self.zoom;
                    let is_double_click = state
                        .last_click_at
                        .is_some_and(|last| now.duration_since(last) <= Duration::from_millis(300));
                    state.last_click_at = Some(now);

                    if in_viewport && is_double_click {
                        state.drag_anchor_norm = None;
                        state.drag_current_norm = None;
                        state.drag_viewport_start_offset = None;
                        return Some(Action::publish((self.on_view_changed)(1.0, 0.0)));
                    }

                    if in_viewport {
                        state.drag_viewport_start_offset = Some(self.offset_norm);
                        state.drag_anchor_norm = Some(norm);
                        state.drag_current_norm = Some(norm);
                        state.hover_norm = Some(norm);
                        return Some(Action::publish((self.on_hover)(Some(norm))));
                    }

                    state.drag_viewport_start_offset = None;
                    state.drag_anchor_norm = Some(norm);
                    state.drag_current_norm = Some(norm);
                    state.hover_norm = Some(norm);
                    return Some(Action::publish((self.on_hover)(Some(norm))));
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let norm = cursor
                    .position_in(bounds)
                    .map(|p| (p.x / bounds.width).clamp(0.0, 1.0) as f64);
                state.hover_norm = norm;
                if let Some(norm) = norm {
                    if let (Some(anchor), Some(start_offset)) =
                        (state.drag_anchor_norm, state.drag_viewport_start_offset)
                    {
                        let delta = norm - anchor;
                        let max_offset = (1.0 - 1.0 / self.zoom).max(0.0);
                        let new_offset = (start_offset + delta).clamp(0.0, max_offset);
                        state.drag_current_norm = Some(norm);
                        return Some(Action::publish((self.on_view_changed)(
                            self.zoom, new_offset,
                        )));
                    } else if state.drag_anchor_norm.is_some() {
                        state.drag_current_norm = Some(norm);
                    }
                    return Some(Action::publish((self.on_hover)(Some(norm))));
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                state.hover_norm = None;
                if state.drag_anchor_norm.is_none() && state.drag_viewport_start_offset.is_none() {
                    return Some(Action::publish((self.on_hover)(None)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.drag_viewport_start_offset.is_some() {
                    state.drag_viewport_start_offset = None;
                    state.drag_anchor_norm = None;
                    state.drag_current_norm = None;
                    return None;
                }
                if let (Some(anchor), Some(current)) =
                    (state.drag_anchor_norm, state.drag_current_norm)
                {
                    state.drag_anchor_norm = None;
                    state.drag_current_norm = None;
                    let lo = anchor.min(current);
                    let hi = anchor.max(current);
                    let span = hi - lo;
                    if span < 0.015 {
                        return Some(Action::publish((self.on_seek)(current)));
                    }
                    let zoom = (1.0 / span).clamp(1.0, MAX_WAVEFORM_ZOOM);
                    let offset = lo.clamp(0.0, (1.0 - 1.0 / zoom).max(0.0));
                    return Some(Action::publish((self.on_view_changed)(zoom, offset)));
                }
            }
            _ => {}
        }
        None
    }

    fn mouse_interaction(
        &self,
        state: &OverviewState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.drag_viewport_start_offset.is_some() {
            mouse::Interaction::Grabbing
        } else if state.drag_anchor_norm.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Drawing helpers -- overview (full-song scale)
// ---------------------------------------------------------------------------

fn draw_background(frame: &mut Frame, size: Size, palette: WaveformPalette) {
    frame.fill_rectangle(Point::ORIGIN, size, palette.background);
}

fn draw_empty(frame: &mut Frame, size: Size, palette: WaveformPalette) {
    let cy = size.height / 2.0;
    let path = Path::new(|b| {
        b.move_to(Point::new(0.0, cy));
        b.line_to(Point::new(size.width, cy));
    });
    frame.stroke(
        &path,
        Stroke::default()
            .with_color(Color {
                a: 0.65,
                ..palette.unfilled
            })
            .with_width(1.0),
    );
}

fn draw_bars(
    frame: &mut Frame,
    size: Size,
    peaks: &[(f32, f32)],
    palette: WaveformPalette,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
) {
    let rect = Rectangle {
        x: 0.0,
        y: OVERVIEW_INSET_Y,
        width: size.width,
        height: (size.height - OVERVIEW_INSET_Y * 2.0).max(1.0),
    };

    let w = rect.width;
    let h = rect.height;
    let cy = rect.y + h / 2.0;
    let amp = h * 0.44;
    let n_peaks = peaks.len();
    if n_peaks == 0 || w < 1.0 {
        return;
    }

    let loop_range = loop_range_norm(loop_in, loop_out, duration);
    let progress = progress_norm(position, duration);
    let n_cols = w as usize;

    if let Some((lo, hi)) = loop_range {
        let x = rect.x + lo * rect.width;
        let width = ((hi - lo) * rect.width).max(1.0);
        frame.fill_rectangle(
            Point::new(x, rect.y),
            Size::new(width, rect.height),
            palette.loop_region,
        );
    }

    let played_width = rect.width * progress;
    if played_width > 0.0 {
        frame.fill_rectangle(
            Point::new(rect.x, rect.y),
            Size::new(played_width, rect.height),
            Color {
                a: 0.10,
                ..palette.filled
            },
        );
    }

    for col in 0..n_cols {
        let p0 = (col * n_peaks / n_cols).min(n_peaks - 1);
        let p1 = ((col + 1) * n_peaks / n_cols).min(n_peaks);
        let slice = &peaks[p0..p1.max(p0 + 1)];

        let (mn, mx) = slice
            .iter()
            .fold((f32::MAX, f32::MIN), |(mn, mx), &(lo, hi)| {
                (mn.min(lo), mx.max(hi))
            });
        let mn = mn.clamp(-1.0, 1.0);
        let mx = mx.clamp(-1.0, 1.0);

        let x = rect.x + col as f32;
        let y_top = cy - mx * amp;
        let bar_h = ((cy - mn * amp) - y_top).max(1.0);

        let norm = col as f32 / w;
        let color = if norm <= progress {
            palette.filled
        } else {
            palette.unfilled
        };

        frame.fill_rectangle(Point::new(x, y_top), Size::new(1.0, bar_h), color);
    }
}

fn draw_cursor(
    frame: &mut Frame,
    size: Size,
    palette: WaveformPalette,
    position: Duration,
    duration: Duration,
) {
    if duration.is_zero() {
        return;
    }
    let x = (position.as_secs_f64() / duration.as_secs_f64()) as f32 * size.width;
    frame.stroke(
        &vline(x, size.height),
        Stroke::default()
            .with_color(palette.cursor_glow())
            .with_width(GLOW_CURSOR_WIDTH),
    );
    frame.stroke(
        &vline(x, size.height),
        Stroke::default().with_color(palette.cursor).with_width(1.5),
    );
}

// ---------------------------------------------------------------------------
// Drawing helpers -- detail (zoomed view)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn draw_detail_waveform(
    frame: &mut Frame,
    size: Size,
    peaks: &[(f32, f32)],
    samples: Option<&[f32]>,
    palette: WaveformPalette,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
) {
    let samples_per_px = visible_samples_per_px(samples, size, zoom);
    if let Some(samples) = samples {
        if samples_per_px <= DETAIL_LINE_MODE_SAMPLES_PER_PX {
            draw_samples_zoomed(
                frame,
                size,
                samples,
                palette,
                position,
                loop_in,
                loop_out,
                duration,
                zoom,
                offset_norm,
            );
        } else if samples_per_px <= DETAIL_DENSE_BAR_MODE_SAMPLES_PER_PX {
            draw_dense_bars_zoomed(
                frame,
                size,
                samples,
                palette,
                position,
                loop_in,
                loop_out,
                duration,
                zoom,
                offset_norm,
            );
        } else {
            draw_bars_zoomed(
                frame,
                size,
                peaks,
                palette,
                position,
                loop_in,
                loop_out,
                duration,
                zoom,
                offset_norm,
            );
        }
    } else {
        draw_bars_zoomed(
            frame,
            size,
            peaks,
            palette,
            position,
            loop_in,
            loop_out,
            duration,
            zoom,
            offset_norm,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bars_zoomed(
    frame: &mut Frame,
    size: Size,
    peaks: &[(f32, f32)],
    palette: WaveformPalette,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
) {
    let rect = Rectangle {
        x: 0.0,
        y: DETAIL_INSET_Y,
        width: size.width,
        height: (size.height - DETAIL_INSET_Y * 2.0).max(1.0),
    };

    let w = rect.width;
    let h = rect.height;
    let cy = rect.y + h / 2.0;
    let amp = h * 0.46;
    let n_peaks = peaks.len();
    if n_peaks == 0 || w < 1.0 {
        return;
    }

    let loop_range = loop_range_norm(loop_in, loop_out, duration);
    let progress = progress_norm(position, duration);
    let n_cols = w as usize;

    if let Some((lo, hi)) = loop_range {
        let start = ((lo as f64 - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * size.width;
        let end = ((hi as f64 - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * size.width;
        if end > start {
            frame.fill_rectangle(
                Point::new(start, rect.y),
                Size::new((end - start).max(1.0), rect.height),
                palette.loop_region,
            );
        }
    }

    let played_end = ((progress as f64 - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * rect.width;
    if played_end > 0.0 {
        frame.fill_rectangle(
            Point::new(rect.x, rect.y),
            Size::new(played_end, rect.height),
            Color {
                a: 0.08,
                ..palette.filled
            },
        );
    }

    for col in 0..n_cols {
        let vp_norm = col as f64 / w as f64;
        let track_norm = (offset_norm + vp_norm / zoom).clamp(0.0, 1.0) as f32;
        let next_track_norm =
            (offset_norm + (col + 1) as f64 / w as f64 / zoom).clamp(0.0, 1.0) as f32;

        let p0 = ((track_norm as f64 * n_peaks as f64) as usize).min(n_peaks - 1);
        let p1 = ((next_track_norm as f64 * n_peaks as f64).ceil() as usize).clamp(p0 + 1, n_peaks);
        let slice = &peaks[p0..p1];

        let (mn, mx) = slice
            .iter()
            .fold((f32::MAX, f32::MIN), |(mn, mx), &(lo, hi)| {
                (mn.min(lo), mx.max(hi))
            });
        let mn = mn.clamp(-1.0, 1.0);
        let mx = mx.clamp(-1.0, 1.0);

        let y_top = cy - mx * amp;
        let bar_h = ((cy - mn * amp) - y_top).max(1.0);

        let color = if track_norm <= progress {
            palette.filled
        } else {
            palette.unfilled
        };

        frame.fill_rectangle(
            Point::new(rect.x + col as f32, y_top),
            Size::new(1.0, bar_h),
            color,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dense_bars_zoomed(
    frame: &mut Frame,
    size: Size,
    samples: &[f32],
    palette: WaveformPalette,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
) {
    let rect = Rectangle {
        x: 0.0,
        y: DETAIL_INSET_Y,
        width: size.width,
        height: (size.height - DETAIL_INSET_Y * 2.0).max(1.0),
    };

    if samples.is_empty() || rect.width < 1.0 || duration.is_zero() {
        return;
    }

    let h = rect.height;
    let cy = rect.y + h / 2.0;
    let amp = h * 0.47;
    let progress = progress_norm(position, duration);
    let loop_range = loop_range_norm(loop_in, loop_out, duration);

    if let Some((lo, hi)) = loop_range {
        let start = ((lo as f64 - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * size.width;
        let end = ((hi as f64 - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * size.width;
        if end > start {
            frame.fill_rectangle(
                Point::new(start, rect.y),
                Size::new((end - start).max(1.0), rect.height),
                palette.loop_region,
            );
        }
    }

    let played_end = ((progress as f64 - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * rect.width;
    if played_end > 0.0 {
        frame.fill_rectangle(
            Point::new(rect.x, rect.y),
            Size::new(played_end, rect.height),
            Color {
                a: 0.07,
                ..palette.filled
            },
        );
    }

    let total = samples.len();
    let visible_start = ((offset_norm * total as f64).floor() as usize).min(total - 1);
    let mut visible_end = (((offset_norm + 1.0 / zoom) * total as f64).ceil() as usize).min(total);
    if visible_end <= visible_start + 1 {
        visible_end = (visible_start + 2).min(total);
    }

    let n_cols = rect.width.max(1.0) as usize;
    for col in 0..n_cols {
        let x0 = visible_start + (col * (visible_end - visible_start) / n_cols);
        let x1 = visible_start + ((col + 1) * (visible_end - visible_start) / n_cols);
        let hi = x1.max(x0 + 1).min(total);
        let slice = &samples[x0..hi];
        if slice.is_empty() {
            continue;
        }

        let (mn, mx, sum) = slice
            .iter()
            .fold((f32::MAX, f32::MIN, 0.0f32), |(mn, mx, sum), &sample| {
                (mn.min(sample), mx.max(sample), sum + sample)
            });
        let avg = sum / slice.len() as f32;

        let y_top = cy - mx.clamp(-1.0, 1.0) * amp;
        let y_bottom = cy - mn.clamp(-1.0, 1.0) * amp;
        let bar_h = (y_bottom - y_top).max(1.0);

        let track_norm = ((x0 + hi.saturating_sub(x0) / 2) as f64
            / total.saturating_sub(1).max(1) as f64)
            .clamp(0.0, 1.0) as f32;
        let color = if track_norm <= progress {
            palette.filled
        } else {
            palette.unfilled
        };

        let x = rect.x + col as f32;
        frame.fill_rectangle(Point::new(x, y_top), Size::new(1.0, bar_h), color);

        let avg_y = cy - avg.clamp(-1.0, 1.0) * amp;
        frame.fill_rectangle(
            Point::new(x, avg_y - 0.5),
            Size::new(1.0, 1.0),
            Color { a: 0.85, ..color },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_samples_zoomed(
    frame: &mut Frame,
    size: Size,
    samples: &[f32],
    palette: WaveformPalette,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
) {
    let rect = Rectangle {
        x: 0.0,
        y: DETAIL_INSET_Y,
        width: size.width,
        height: (size.height - DETAIL_INSET_Y * 2.0).max(1.0),
    };

    if samples.is_empty() || rect.width < 1.0 || duration.is_zero() {
        return;
    }

    let h = rect.height;
    let cy = rect.y + h / 2.0;
    let amp = h * 0.48;
    let progress = progress_norm(position, duration) as f64;
    let loop_range = loop_range_norm(loop_in, loop_out, duration);

    if let Some((lo, hi)) = loop_range {
        let start = ((lo as f64 - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * size.width;
        let end = ((hi as f64 - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * size.width;
        if end > start {
            frame.fill_rectangle(
                Point::new(start, rect.y),
                Size::new((end - start).max(1.0), rect.height),
                palette.loop_region,
            );
        }
    }

    let played_end = ((progress - offset_norm) * zoom).clamp(0.0, 1.0) as f32 * rect.width;
    if played_end > 0.0 {
        frame.fill_rectangle(
            Point::new(rect.x, rect.y),
            Size::new(played_end, rect.height),
            Color {
                a: 0.06,
                ..palette.filled
            },
        );
    }

    let total = samples.len();
    let start_idx = ((offset_norm * total as f64).floor() as usize).min(total - 1);
    let mut end_idx = (((offset_norm + 1.0 / zoom) * total as f64).ceil() as usize).min(total);
    if end_idx <= start_idx + 1 {
        end_idx = (start_idx + 2).min(total);
    }
    let visible = &samples[start_idx..end_idx];
    let visible_len = visible.len();
    if visible_len < 2 {
        return;
    }

    let detail_points: Vec<(f32, f32, f64)> = visible
        .iter()
        .enumerate()
        .map(|(i, sample)| {
            let track_norm = (start_idx + i) as f64 / (total.saturating_sub(1).max(1)) as f64;
            let x = (((track_norm - offset_norm) * zoom).clamp(0.0, 1.0) as f32) * rect.width;
            let y = cy - sample.clamp(-1.0, 1.0) * amp;
            (x, y, track_norm)
        })
        .collect();

    if detail_points.len() >= 2 {
        let unplayed_path = Path::new(|b| {
            let (x0, y0, _) = detail_points[0];
            b.move_to(Point::new(rect.x + x0, y0));
            for &(x, y, _) in detail_points.iter().skip(1) {
                b.line_to(Point::new(rect.x + x, y));
            }
        });
        frame.stroke(
            &unplayed_path,
            Stroke::default()
                .with_color(palette.unfilled)
                .with_width(1.25),
        );

        let mut played_points: Vec<(f32, f32)> = detail_points
            .iter()
            .take_while(|(_, _, track_norm)| *track_norm <= progress)
            .map(|&(x, y, _)| (x, y))
            .collect();
        if played_points.len() == 1
            && let Some(&(x, y, _)) = detail_points.get(1)
        {
            played_points.push((x, y));
        }
        if played_points.len() >= 2 {
            let played_path = Path::new(|b| {
                let (x0, y0) = played_points[0];
                b.move_to(Point::new(rect.x + x0, y0));
                for &(x, y) in played_points.iter().skip(1) {
                    b.line_to(Point::new(rect.x + x, y));
                }
            });
            frame.stroke(
                &played_path,
                Stroke::default().with_color(palette.filled).with_width(1.7),
            );
        }
    }

    let samples_per_px = visible_len as f64 / rect.width.max(1.0) as f64;
    if samples_per_px <= DETAIL_DOT_MODE_SAMPLES_PER_PX {
        for &(x, y, track_norm) in &detail_points {
            let color = if track_norm <= progress {
                palette.filled
            } else {
                palette.unfilled
            };
            frame.fill(
                &Path::circle(Point::new(rect.x + x, y), SAMPLE_DOT_RADIUS),
                color,
            );
        }
    }
}

fn draw_beat_grid(
    frame: &mut Frame,
    size: Size,
    bpm: Option<f64>,
    _tempo_ratio: f64,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
    beat_offset_secs: f64,
    beats_per_bar: u8,
    downbeat_phase: u8,
    beat_times: &[f64],
    downbeat_times: &[f64],
) {
    let dur_secs = duration.as_secs_f64();
    if dur_secs <= 0.0 {
        return;
    }

    let visible_dur_secs = dur_secs / zoom;
    if !beat_times.is_empty() {
        let px_per_beat = estimate_px_per_event(beat_times, visible_dur_secs, size.width as f64);
        if px_per_beat < MIN_PX_PER_BEAT {
            return;
        }
        draw_event_grid(
            frame,
            size,
            dur_secs,
            zoom,
            offset_norm,
            beat_times,
            downbeat_times,
        );
        return;
    }

    let bpm = match bpm {
        Some(b) if b > 0.0 => b,
        _ => return,
    };
    let beat_dur_secs = 60.0 / bpm;
    let px_per_beat = (beat_dur_secs / visible_dur_secs) * size.width as f64;
    if px_per_beat < MIN_PX_PER_BEAT {
        return;
    }
    let visible_start_secs = offset_norm * dur_secs;
    let visible_end_secs = visible_start_secs + visible_dur_secs;
    let phase_origin = beat_offset_secs.rem_euclid(beat_dur_secs);
    let first_beat = ((visible_start_secs - phase_origin) / beat_dur_secs).floor() as i64;
    let last_beat = ((visible_end_secs - phase_origin) / beat_dur_secs).ceil() as i64;
    let beats_per_bar = beats_per_bar.max(1) as i64;
    let downbeat_phase = (downbeat_phase as i64).rem_euclid(beats_per_bar);

    for beat_idx in first_beat..=last_beat {
        let beat_secs = phase_origin + beat_idx as f64 * beat_dur_secs;
        if beat_secs < 0.0 || beat_secs > dur_secs {
            continue;
        }
        let track_norm = beat_secs / dur_secs;
        let vp_norm = (track_norm - offset_norm) * zoom;
        if !(0.0..=1.0).contains(&vp_norm) {
            continue;
        }
        let x = (vp_norm * size.width as f64) as f32;

        let is_bar = (beat_idx - downbeat_phase).rem_euclid(beats_per_bar) == 0;
        let (color, width) = if is_bar {
            (BAR_LINE, 1.0)
        } else {
            (BEAT_LINE, 1.0)
        };
        frame.stroke(
            &vline(x, size.height),
            Stroke::default().with_color(color).with_width(width),
        );
    }
}

fn draw_event_grid(
    frame: &mut Frame,
    size: Size,
    dur_secs: f64,
    zoom: f64,
    offset_norm: f64,
    beat_times: &[f64],
    downbeat_times: &[f64],
) {
    let tolerance = event_match_tolerance(beat_times);
    for &beat_secs in beat_times {
        if beat_secs < 0.0 || beat_secs > dur_secs {
            continue;
        }
        let track_norm = beat_secs / dur_secs;
        let vp_norm = (track_norm - offset_norm) * zoom;
        if !(0.0..=1.0).contains(&vp_norm) {
            continue;
        }
        let x = (vp_norm * size.width as f64) as f32;
        let is_bar = downbeat_times
            .iter()
            .any(|&downbeat| (downbeat - beat_secs).abs() <= tolerance);
        let color = if is_bar { BAR_LINE } else { BEAT_LINE };
        frame.stroke(
            &vline(x, size.height),
            Stroke::default().with_color(color).with_width(1.0),
        );
    }
}

fn estimate_px_per_event(event_times: &[f64], visible_dur_secs: f64, width: f64) -> f64 {
    let mut intervals: Vec<f64> = event_times
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|dt| *dt > 0.01)
        .collect();
    if intervals.is_empty() || visible_dur_secs <= 0.0 {
        return 0.0;
    }
    intervals.sort_by(|a, b| a.total_cmp(b));
    let median = intervals[intervals.len() / 2];
    width * (median / visible_dur_secs)
}

fn event_match_tolerance(event_times: &[f64]) -> f64 {
    let mut intervals: Vec<f64> = event_times
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|dt| *dt > 0.01)
        .collect();
    if intervals.is_empty() {
        return 0.05;
    }
    intervals.sort_by(|a, b| a.total_cmp(b));
    let median = intervals[intervals.len() / 2];
    (median * 0.2).clamp(0.02, 0.12)
}

fn draw_tempo_sections(
    frame: &mut Frame,
    size: Size,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
    sections: &[TempoSection],
) {
    if sections.is_empty() || duration.is_zero() {
        return;
    }
    let dur_secs = duration.as_secs_f64();

    // Draw a marker at each section boundary (skip the very first start).
    for section in sections {
        let boundary_secs = section.start_secs;
        if boundary_secs <= 0.0 {
            // First section -- draw a BPM label at the left edge instead.
            let label = format!("{:.0} BPM", section.bpm);
            frame.fill_text(Text {
                content: label,
                position: Point::new(4.0, 4.0),
                color: TEMPO_CHANGE_TEXT,
                size: Pixels(10.0),
                line_height: text::LineHeight::default(),
                font: Font::MONOSPACE,
                align_x: text::Alignment::Left,
                align_y: alignment::Vertical::Top,
                max_width: f32::INFINITY,
                shaping: text::Shaping::Basic,
            });
            continue;
        }
        let track_norm = boundary_secs / dur_secs;
        let vp_norm = (track_norm - offset_norm) * zoom;
        if !(0.0..=1.0).contains(&vp_norm) {
            continue;
        }
        let x = (vp_norm * size.width as f64) as f32;

        // Vertical boundary line.
        frame.stroke(
            &vline(x, size.height),
            Stroke::default()
                .with_color(TEMPO_CHANGE_LINE)
                .with_width(1.5),
        );

        // BPM label above the line.
        let label = format!("{:.0}", section.bpm);
        frame.fill_text(Text {
            content: label,
            position: Point::new(x + 3.0, 4.0),
            color: TEMPO_CHANGE_TEXT,
            size: Pixels(10.0),
            line_height: text::LineHeight::default(),
            font: Font::MONOSPACE,
            align_x: text::Alignment::Left,
            align_y: alignment::Vertical::Top,
            max_width: f32::INFINITY,
            shaping: text::Shaping::Basic,
        });
    }
}

fn draw_loop_markers_zoomed(
    frame: &mut Frame,
    size: Size,
    palette: WaveformPalette,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
) {
    if duration.is_zero() {
        return;
    }
    let dur_secs = duration.as_secs_f64();

    for t in [loop_in, loop_out].into_iter().flatten() {
        let track_norm = t.as_secs_f64() / dur_secs;
        let vp_norm = (track_norm - offset_norm) * zoom;
        if (0.0..=1.0).contains(&vp_norm) {
            let x = (vp_norm * size.width as f64) as f32;
            frame.stroke(
                &vline(x, size.height),
                Stroke::default()
                    .with_color(palette.cursor_glow())
                    .with_width(GLOW_CURSOR_WIDTH),
            );
            frame.stroke(
                &vline(x, size.height),
                Stroke::default().with_color(palette.marker).with_width(2.0),
            );
        }
    }
}

fn draw_cursor_zoomed(
    frame: &mut Frame,
    size: Size,
    palette: WaveformPalette,
    position: Duration,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
) {
    if duration.is_zero() {
        return;
    }
    let track_norm = position.as_secs_f64() / duration.as_secs_f64();
    let vp_norm = (track_norm - offset_norm) * zoom;
    if !(0.0..=1.0).contains(&vp_norm) {
        return;
    }
    let x = (vp_norm * size.width as f64) as f32;
    frame.stroke(
        &vline(x, size.height),
        Stroke::default()
            .with_color(palette.cursor_glow())
            .with_width(GLOW_CURSOR_WIDTH),
    );
    frame.stroke(
        &vline(x, size.height),
        Stroke::default().with_color(palette.cursor).with_width(1.5),
    );
}

// ---------------------------------------------------------------------------
// Utilities
// ---------------------------------------------------------------------------

fn vline(x: f32, height: f32) -> Path {
    Path::new(|b| {
        b.move_to(Point::new(x, 0.0));
        b.line_to(Point::new(x, height));
    })
}

/// Returns `Some((lo, hi))` normalised loop region, or `None` if either point
/// is unset or the duration is zero.
fn loop_range_norm(
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
) -> Option<(f32, f32)> {
    if duration.is_zero() {
        return None;
    }
    let (a, b) = (loop_in?, loop_out?);
    let lo = (a.as_secs_f64() / duration.as_secs_f64()) as f32;
    let hi = (b.as_secs_f64() / duration.as_secs_f64()) as f32;
    Some(if lo <= hi { (lo, hi) } else { (hi, lo) })
}

fn progress_norm(position: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        0.0
    } else {
        (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) as f32
    }
}

fn visible_samples_per_px(samples: Option<&[f32]>, size: Size, zoom: f64) -> f64 {
    let Some(samples) = samples else {
        return f64::INFINITY;
    };
    if samples.is_empty() || size.width <= 0.0 {
        return f64::INFINITY;
    }
    (samples.len() as f64 / zoom) / size.width.max(1.0) as f64
}

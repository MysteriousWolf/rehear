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
use std::time::Duration;

use iced::keyboard;
use iced::mouse;
use iced::widget::Action;
use iced::widget::canvas::{Cache, Frame, Geometry, Path, Program, Stroke};
use iced::{Color, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme};

// ---------------------------------------------------------------------------
// Colours
// ---------------------------------------------------------------------------

const BG: Color = Color {
    r: 0.102,
    g: 0.102,
    b: 0.180,
    a: 1.0,
};
const WAVE: Color = Color {
    r: 0.227,
    g: 0.227,
    b: 0.361,
    a: 1.0,
};
const WAVE_LOOP: Color = Color {
    r: 0.306,
    g: 0.800,
    b: 0.639,
    a: 0.9,
};
const MARKER: Color = Color {
    r: 0.914,
    g: 0.271,
    b: 0.376,
    a: 1.0,
};
const CURSOR: Color = Color {
    r: 1.00,
    g: 1.00,
    b: 1.00,
    a: 0.90,
};
const HOVER: Color = Color {
    r: 1.00,
    g: 1.00,
    b: 1.00,
    a: 0.18,
};
/// Overview: visible-window highlight fill.
const VIEWPORT_FILL: Color = Color {
    r: 1.00,
    g: 1.00,
    b: 1.00,
    a: 0.06,
};
/// Overview: visible-window highlight border.
const VIEWPORT_BORDER: Color = Color {
    r: 1.00,
    g: 1.00,
    b: 1.00,
    a: 0.28,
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

const DETAIL_HEIGHT: f32 = 96.0;
const OVERVIEW_HEIGHT: f32 = 24.0;

// Minimum pixels-per-beat below which the beat grid is hidden.
const MIN_PX_PER_BEAT: f64 = 8.0;

// ---------------------------------------------------------------------------
// Public: detail waveform
// ---------------------------------------------------------------------------

/// Build a zoomable waveform element with beat grid and scrubbing support.
#[allow(clippy::too_many_arguments)]
pub fn detail<M: Clone + 'static>(
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    duration: Duration,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    zoom: f64,
    offset_norm: f64,
    bpm: Option<f64>,
    tempo_ratio: f64,
    on_loop_in: fn(f64) -> M,
    on_loop_out: fn(f64) -> M,
    on_hover: fn(Option<Duration>) -> M,
    on_view_changed: fn(f64, f64) -> M,
    on_scrub_start: fn(Duration) -> M,
    on_scrub_move: fn(Duration) -> M,
    scrub_end_msg: M,
) -> Element<'static, M> {
    iced::widget::canvas(DetailProgram {
        peaks,
        duration,
        position,
        loop_in,
        loop_out,
        zoom,
        offset_norm,
        bpm,
        tempo_ratio,
        on_loop_in,
        on_loop_out,
        on_hover,
        on_view_changed,
        on_scrub_start,
        on_scrub_move,
        scrub_end_msg,
    })
    .width(Length::Fill)
    .height(Length::Fixed(DETAIL_HEIGHT))
    .into()
}

// ---------------------------------------------------------------------------
// Public: overview bar
// ---------------------------------------------------------------------------

/// Build a full-song progress bar element with viewport indicator.
#[allow(clippy::too_many_arguments)]
pub fn overview<M: Clone + 'static>(
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    duration: Duration,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    zoom: f64,
    offset_norm: f64,
    on_seek: fn(f64) -> M,
) -> Element<'static, M> {
    iced::widget::canvas(OverviewProgram {
        peaks,
        duration,
        position,
        loop_in,
        loop_out,
        zoom,
        offset_norm,
        on_seek,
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
    duration: Duration,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    zoom: f64,
    offset_norm: f64,
    bpm: Option<f64>,
    tempo_ratio: f64,
    on_loop_in: fn(f64) -> M,
    on_loop_out: fn(f64) -> M,
    on_hover: fn(Option<Duration>) -> M,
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
    last_loop_in: Option<Duration>,
    last_loop_out: Option<Duration>,
    last_size: Option<Size>,
    last_zoom: f64,
    last_offset_norm: f64,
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
            last_loop_in: None,
            last_loop_out: None,
            last_size: None,
            last_zoom: 1.0,
            last_offset_norm: 0.0,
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
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let size = bounds.size();

        // Invalidate the static cache when any waveform-layer dependency changes.
        {
            let peaks_ptr = self.peaks.as_ref().map_or(0, |p| Arc::as_ptr(p) as usize);
            let changed = peaks_ptr != state.last_peaks_ptr
                || state.last_loop_in != self.loop_in
                || state.last_loop_out != self.loop_out
                || state.last_size != Some(size)
                || (state.last_zoom - self.zoom).abs() > 1e-9
                || (state.last_offset_norm - self.offset_norm).abs() > 1e-9;
            if changed {
                state.waveform_cache.borrow_mut().clear();
                unsafe {
                    let s = state as *const DetailState as *mut DetailState;
                    (*s).last_peaks_ptr = peaks_ptr;
                    (*s).last_loop_in = self.loop_in;
                    (*s).last_loop_out = self.loop_out;
                    (*s).last_size = Some(size);
                    (*s).last_zoom = self.zoom;
                    (*s).last_offset_norm = self.offset_norm;
                }
            }
        }

        // Layer 0: static waveform + beat grid + loop markers (cached).
        let waveform = state
            .waveform_cache
            .borrow_mut()
            .draw(renderer, size, |frame| {
                draw_background(frame, size);
                if let Some(ref peaks) = self.peaks {
                    draw_bars_zoomed(
                        frame,
                        size,
                        peaks,
                        self.loop_in,
                        self.loop_out,
                        self.duration,
                        self.zoom,
                        self.offset_norm,
                    );
                } else {
                    draw_empty(frame, size);
                }
                draw_beat_grid(
                    frame,
                    size,
                    self.bpm,
                    self.tempo_ratio,
                    self.duration,
                    self.zoom,
                    self.offset_norm,
                );
                draw_loop_markers_zoomed(
                    frame,
                    size,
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
            self.position,
            self.duration,
            self.zoom,
            self.offset_norm,
        );

        let hover = cursor.position_in(bounds).map(|p| p.x / size.width);
        if let Some(norm) = hover {
            let x = norm.clamp(0.0, 1.0) * size.width;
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

                let rounded = norm.map(|n| {
                    let track_n = (self.offset_norm + n / self.zoom).clamp(0.0, 1.0);
                    (track_n * self.duration.as_secs_f64() * 100.0).round() as i64
                });
                let last_rounded = state.last_hover_norm.map(|n| {
                    let track_n = (self.offset_norm + n / self.zoom).clamp(0.0, 1.0);
                    (track_n * self.duration.as_secs_f64() * 100.0).round() as i64
                });

                if rounded != last_rounded {
                    state.last_hover_norm = norm;
                    let hover_dur = norm.map(|n| {
                        let track_n = (self.offset_norm + n / self.zoom).clamp(0.0, 1.0);
                        Duration::from_secs_f64(track_n * self.duration.as_secs_f64())
                    });
                    return Some(Action::publish((self.on_hover)(hover_dur)));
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
                let new_zoom = (self.zoom * factor).clamp(1.0, 128.0);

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
    duration: Duration,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    zoom: f64,
    offset_norm: f64,
    on_seek: fn(f64) -> M,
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
}

impl Default for OverviewState {
    fn default() -> Self {
        Self {
            waveform_cache: RefCell::new(Cache::default()),
            last_peaks_ptr: 0,
            last_loop_in: None,
            last_loop_out: None,
            last_size: None,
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
                || state.last_size != Some(size);
            if changed {
                state.waveform_cache.borrow_mut().clear();
                unsafe {
                    let s = state as *const OverviewState as *mut OverviewState;
                    (*s).last_peaks_ptr = peaks_ptr;
                    (*s).last_loop_in = self.loop_in;
                    (*s).last_loop_out = self.loop_out;
                    (*s).last_size = Some(size);
                }
            }
        }

        // Layer 0: static peaks + loop region (cached).
        let waveform = state
            .waveform_cache
            .borrow_mut()
            .draw(renderer, size, |frame| {
                draw_background(frame, size);
                if let Some(ref peaks) = self.peaks {
                    draw_bars(
                        frame,
                        size,
                        peaks,
                        self.loop_in,
                        self.loop_out,
                        self.duration,
                    );
                } else {
                    draw_empty(frame, size);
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
                VIEWPORT_FILL,
            );
            let border_path = Path::new(|b| {
                b.rectangle(Point::new(vp_x, 0.0), Size::new(vp_w, size.height));
            });
            overlay.stroke(
                &border_path,
                Stroke::default()
                    .with_color(VIEWPORT_BORDER)
                    .with_width(1.0),
            );
        }

        draw_cursor(&mut overlay, size, self.position, self.duration);

        vec![waveform, overlay.into_geometry()]
    }

    fn update(
        &self,
        _state: &mut OverviewState,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event
            && let Some(pos) = cursor.position_in(bounds)
        {
            let norm = (pos.x / bounds.width).clamp(0.0, 1.0) as f64;
            return Some(Action::publish((self.on_seek)(norm)));
        }
        None
    }

    fn mouse_interaction(
        &self,
        _state: &OverviewState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Drawing helpers -- overview (full-song scale)
// ---------------------------------------------------------------------------

fn draw_background(frame: &mut Frame, size: Size) {
    frame.fill_rectangle(Point::ORIGIN, size, BG);
}

fn draw_empty(frame: &mut Frame, size: Size) {
    let cy = size.height / 2.0;
    let path = Path::new(|b| {
        b.move_to(Point::new(0.0, cy));
        b.line_to(Point::new(size.width, cy));
    });
    frame.stroke(
        &path,
        Stroke::default()
            .with_color(Color { a: 0.25, ..WAVE })
            .with_width(1.0),
    );
}

fn draw_bars(
    frame: &mut Frame,
    size: Size,
    peaks: &[(f32, f32)],
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
) {
    let w = size.width;
    let h = size.height;
    let cy = h / 2.0;
    let amp = h * 0.46;
    let n_peaks = peaks.len();
    if n_peaks == 0 || w < 1.0 {
        return;
    }

    let loop_range = loop_range_norm(loop_in, loop_out, duration);
    let n_cols = w as usize;

    for col in 0..n_cols {
        let norm = col as f32 / w;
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

        let y_top = cy - mx * amp;
        let bar_h = ((cy - mn * amp) - y_top).max(1.0);

        let color = match loop_range {
            Some((lo, hi)) if norm >= lo && norm <= hi => WAVE_LOOP,
            _ => WAVE,
        };

        frame.fill_rectangle(Point::new(col as f32, y_top), Size::new(1.0, bar_h), color);
    }
}

fn draw_cursor(frame: &mut Frame, size: Size, position: Duration, duration: Duration) {
    if duration.is_zero() {
        return;
    }
    let x = (position.as_secs_f64() / duration.as_secs_f64()) as f32 * size.width;
    frame.stroke(
        &vline(x, size.height),
        Stroke::default().with_color(CURSOR).with_width(1.5),
    );
}

// ---------------------------------------------------------------------------
// Drawing helpers -- detail (zoomed view)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn draw_bars_zoomed(
    frame: &mut Frame,
    size: Size,
    peaks: &[(f32, f32)],
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
) {
    let w = size.width;
    let h = size.height;
    let cy = h / 2.0;
    let amp = h * 0.46;
    let n_peaks = peaks.len();
    if n_peaks == 0 || w < 1.0 {
        return;
    }

    let loop_range = loop_range_norm(loop_in, loop_out, duration);
    let n_cols = w as usize;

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

        let color = match loop_range {
            Some((lo, hi)) if track_norm >= lo && track_norm <= hi => WAVE_LOOP,
            _ => WAVE,
        };

        frame.fill_rectangle(Point::new(col as f32, y_top), Size::new(1.0, bar_h), color);
    }
}

fn draw_beat_grid(
    frame: &mut Frame,
    size: Size,
    bpm: Option<f64>,
    tempo_ratio: f64,
    duration: Duration,
    zoom: f64,
    offset_norm: f64,
) {
    let bpm = match bpm {
        Some(b) if b > 0.0 => b,
        _ => return,
    };
    let dur_secs = duration.as_secs_f64();
    if dur_secs <= 0.0 {
        return;
    }

    let effective_bpm = bpm * tempo_ratio;
    let beat_dur_secs = 60.0 / effective_bpm;
    let visible_dur_secs = dur_secs / zoom;
    let px_per_beat = (beat_dur_secs / visible_dur_secs) * size.width as f64;

    if px_per_beat < MIN_PX_PER_BEAT {
        return;
    }

    let visible_start_secs = offset_norm * dur_secs;
    let visible_end_secs = visible_start_secs + visible_dur_secs;

    let first_beat = (visible_start_secs / beat_dur_secs).floor() as i64;
    let last_beat = (visible_end_secs / beat_dur_secs).ceil() as i64;

    for beat_idx in first_beat..=last_beat {
        let beat_secs = beat_idx as f64 * beat_dur_secs;
        if beat_secs < 0.0 || beat_secs > dur_secs {
            continue;
        }
        let track_norm = beat_secs / dur_secs;
        let vp_norm = (track_norm - offset_norm) * zoom;
        if !(0.0..=1.0).contains(&vp_norm) {
            continue;
        }
        let x = (vp_norm * size.width as f64) as f32;

        let is_bar = beat_idx % 4 == 0;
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

fn draw_loop_markers_zoomed(
    frame: &mut Frame,
    size: Size,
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
                Stroke::default().with_color(MARKER).with_width(2.0),
            );
        }
    }
}

fn draw_cursor_zoomed(
    frame: &mut Frame,
    size: Size,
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
        Stroke::default().with_color(CURSOR).with_width(1.5),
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

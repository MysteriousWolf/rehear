//! Waveform canvas widget.
//!
//! Renders min/max peak pairs as vertical bars, highlights the loop region,
//! and draws loop-point and playback-cursor markers.
//!
//! Interaction:
//!   - Click         -> seek to that position
//!   - Shift+click   -> set loop-in point
//!   - Alt+click     -> set loop-out point

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use iced::keyboard;
use iced::mouse;
use iced::widget::canvas::{Cache, Frame, Geometry, Path, Program, Stroke};
use iced::widget::Action;
use iced::{Color, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme};

// ---------------------------------------------------------------------------
// Colours
// ---------------------------------------------------------------------------

// Waveform colours -- matched to the app's design-system palette.
const BG: Color = Color { r: 0.102, g: 0.102, b: 0.180, a: 1.0 }; // theme::BG
/// Waveform bars outside the loop region.
const WAVE: Color = Color { r: 0.227, g: 0.227, b: 0.361, a: 1.0 }; // theme::BORDER
/// Waveform bars inside the loop region -- success teal so the region stands out.
const WAVE_LOOP: Color = Color { r: 0.306, g: 0.800, b: 0.639, a: 0.9 }; // theme::SUCCESS
/// Loop in/out marker lines -- primary accent red.
const MARKER: Color = Color { r: 0.914, g: 0.271, b: 0.376, a: 1.0 }; // theme::ACCENT
/// Playback cursor.
const CURSOR: Color = Color { r: 1.00, g: 1.00, b: 1.00, a: 0.90 };
/// Hover position indicator.
const HOVER: Color = Color { r: 1.00, g: 1.00, b: 1.00, a: 0.18 };

const HEIGHT: f32 = 96.0;

// ---------------------------------------------------------------------------
// Public constructor
// ---------------------------------------------------------------------------

/// Build a waveform `Element` ready to be placed in a view.
///
/// All four callbacks are plain function pointers so that callers can pass
/// `Message::Variant` directly without boxing closures.
#[allow(clippy::too_many_arguments)]
pub fn new<Message: Clone + 'static>(
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    duration: Duration,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    on_seek: fn(f64) -> Message,
    on_loop_in: fn(f64) -> Message,
    on_loop_out: fn(f64) -> Message,
    on_hover: fn(Option<Duration>) -> Message,
) -> Element<'static, Message> {
    iced::widget::canvas(WaveformProgram {
        peaks,
        duration,
        position,
        loop_in,
        loop_out,
        on_seek,
        on_loop_in,
        on_loop_out,
        on_hover,
    })
    .width(Length::Fill)
    .height(Length::Fixed(HEIGHT))
    .into()
}

// ---------------------------------------------------------------------------
// Internal Program struct
// ---------------------------------------------------------------------------

struct WaveformProgram<Message> {
    peaks: Option<Arc<Vec<(f32, f32)>>>,
    duration: Duration,
    position: Duration,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    on_seek: fn(f64) -> Message,
    on_loop_in: fn(f64) -> Message,
    on_loop_out: fn(f64) -> Message,
    on_hover: fn(Option<Duration>) -> Message,
}

// ---------------------------------------------------------------------------
// Persistent canvas state
// ---------------------------------------------------------------------------

pub struct WaveformState {
    modifiers: keyboard::Modifiers,
    /// Normalised [0,1] hover position; None when cursor is outside.
    hover_norm: Option<f64>,
    /// Last value emitted for hover so we only send a message on change.
    last_hover_norm: Option<f64>,
    /// Cached waveform geometry (static layer: bars + loop region + markers).
    /// Invalidated whenever peaks, loop region, or canvas size changes.
    waveform_cache: RefCell<Cache>,
    /// Values used when the cache was last rendered -- for invalidation.
    last_peaks_ptr: usize,
    last_loop_in: Option<Duration>,
    last_loop_out: Option<Duration>,
    last_size: Option<Size>,
}

impl Default for WaveformState {
    fn default() -> Self {
        Self {
            modifiers: keyboard::Modifiers::default(),
            hover_norm: None,
            last_hover_norm: None,
            waveform_cache: RefCell::new(Cache::default()),
            last_peaks_ptr: 0,
            last_loop_in: None,
            last_loop_out: None,
            last_size: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Program impl
// ---------------------------------------------------------------------------

impl<Message: Clone + 'static> Program<Message> for WaveformProgram<Message> {
    type State = WaveformState;

    fn draw(
        &self,
        state: &WaveformState,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let size = bounds.size();

        // Invalidate the waveform cache when peaks, loop region, or canvas size changes.
        {
            let peaks_ptr = self.peaks.as_ref().map_or(0, |p| Arc::as_ptr(p) as usize);
            let changed = peaks_ptr != state.last_peaks_ptr
                || state.last_loop_in != self.loop_in
                || state.last_loop_out != self.loop_out
                || state.last_size != Some(size);
            if changed {
                state.waveform_cache.borrow_mut().clear();
                // Update the cached "last known" values through interior mutability.
                // SAFETY: We only write these from within this single-threaded draw call.
                unsafe {
                    let s = state as *const WaveformState as *mut WaveformState;
                    (*s).last_peaks_ptr = peaks_ptr;
                    (*s).last_loop_in = self.loop_in;
                    (*s).last_loop_out = self.loop_out;
                    (*s).last_size = Some(size);
                }
            }
        }

        // Layer 0 -- static waveform (cached).
        let waveform = state.waveform_cache.borrow_mut().draw(renderer, size, |frame| {
            draw_background(frame, size);
            if let Some(ref peaks) = self.peaks {
                draw_bars(frame, size, peaks, self.loop_in, self.loop_out, self.duration);
            } else {
                draw_empty(frame, size);
            }
            draw_loop_markers(frame, size, self.loop_in, self.loop_out, self.duration);
        });

        // Layer 1 -- dynamic: cursor + hover (never cached).
        let mut overlay = Frame::new(renderer, size);
        draw_cursor(&mut overlay, size, self.position, self.duration);

        let hover = cursor.position_in(bounds).map(|p| p.x / size.width);
        if let Some(norm) = hover {
            let x = norm.clamp(0.0, 1.0) * size.width;
            let path = vline(x, size.height);
            overlay.stroke(&path, Stroke::default().with_color(HOVER).with_width(1.0));
        }

        vec![waveform, overlay.into_geometry()]
    }

    fn update(
        &self,
        state: &mut WaveformState,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        match event {
            // Track modifier keys.
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                state.modifiers = *m;
            }

            // Click -- seek or set loop points.
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    let norm = (pos.x / bounds.width).clamp(0.0, 1.0) as f64;
                    let msg = if state.modifiers.shift() {
                        (self.on_loop_in)(norm)
                    } else if state.modifiers.alt() {
                        (self.on_loop_out)(norm)
                    } else {
                        (self.on_seek)(norm)
                    };
                    return Some(Action::publish(msg));
                }
            }

            // Cursor movement -- update hover tooltip.
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let norm = cursor
                    .position_in(bounds)
                    .map(|p| (p.x / bounds.width).clamp(0.0, 1.0) as f64);
                state.hover_norm = norm;

                // Only emit a message when the rounded centisecond changes.
                let rounded = norm.map(|n| {
                    let secs = n * self.duration.as_secs_f64();
                    (secs * 100.0).round() as i64
                });
                let last_rounded = state.last_hover_norm.map(|n| {
                    let secs = n * self.duration.as_secs_f64();
                    (secs * 100.0).round() as i64
                });

                if rounded != last_rounded {
                    state.last_hover_norm = norm;
                    let hover_dur = norm
                        .map(|n| Duration::from_secs_f64(n * self.duration.as_secs_f64()));
                    return Some(Action::publish((self.on_hover)(hover_dur)));
                }
            }

            // Cursor left -- clear hover.
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hover_norm.is_some() {
                    state.hover_norm = None;
                    state.last_hover_norm = None;
                    return Some(Action::publish((self.on_hover)(None)));
                }
            }

            _ => {}
        }

        None
    }

    fn mouse_interaction(
        &self,
        _state: &WaveformState,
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
// Drawing helpers
// ---------------------------------------------------------------------------

fn draw_background(frame: &mut Frame, size: Size) {
    frame.fill_rectangle(Point::ORIGIN, size, BG);
}

fn draw_empty(frame: &mut Frame, size: Size) {
    // Thin centre line when no track is loaded.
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

    // Normalised loop region for colour lookup.
    let loop_range = loop_range_norm(loop_in, loop_out, duration);

    let n_cols = w as usize;
    for col in 0..n_cols {
        let norm = col as f32 / w;

        // Map this column to a range of stored peak pairs.
        let p0 = (col * n_peaks / n_cols).min(n_peaks - 1);
        let p1 = ((col + 1) * n_peaks / n_cols).min(n_peaks);
        let slice = &peaks[p0..p1.max(p0 + 1)];

        let (mn, mx) = slice.iter().fold((f32::MAX, f32::MIN), |(mn, mx), &(lo, hi)| {
            (mn.min(lo), mx.max(hi))
        });
        let mn = mn.clamp(-1.0, 1.0);
        let mx = mx.clamp(-1.0, 1.0);

        let y_top = cy - mx * amp;
        let y_bot = cy - mn * amp;
        let bar_h = (y_bot - y_top).max(1.0);

        let color = match loop_range {
            Some((lo, hi)) if norm >= lo && norm <= hi => WAVE_LOOP,
            _ => WAVE,
        };

        frame.fill_rectangle(
            Point::new(col as f32, y_top),
            Size::new(1.0, bar_h),
            color,
        );
    }
}

fn draw_loop_markers(
    frame: &mut Frame,
    size: Size,
    loop_in: Option<Duration>,
    loop_out: Option<Duration>,
    duration: Duration,
) {
    if duration.is_zero() {
        return;
    }
    let stroke = Stroke::default().with_color(MARKER).with_width(2.0);
    if let Some(t) = loop_in {
        let x = (t.as_secs_f64() / duration.as_secs_f64()) as f32 * size.width;
        frame.stroke(&vline(x, size.height), stroke.clone());
    }
    if let Some(t) = loop_out {
        let x = (t.as_secs_f64() / duration.as_secs_f64()) as f32 * size.width;
        frame.stroke(&vline(x, size.height), stroke);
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

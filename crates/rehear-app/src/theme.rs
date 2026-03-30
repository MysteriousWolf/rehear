//! Rehear design system: color palette, spacing, and Iced style functions.
//!
//! All style functions have the signature expected by Iced 0.14's `.style()`
//! method and can be passed directly:  `button(...).style(theme::btn_primary)`.

use iced::widget::{button, container, pick_list, slider, text, text_input};
use iced::{Background, Border, Color, Shadow};

// ---------------------------------------------------------------------------
// Color palette
// ---------------------------------------------------------------------------

/// Deep dark blue -- window / root background.
pub const BG: Color = Color {
    r: 0.102,
    g: 0.102,
    b: 0.180,
    a: 1.0,
}; // #1a1a2e
/// Slightly lighter surface used for input fields and inactive controls.
pub const SURFACE: Color = Color {
    r: 0.145,
    g: 0.145,
    b: 0.251,
    a: 1.0,
}; // #252540
/// Card / panel background -- raised above BG.
pub const CARD: Color = Color {
    r: 0.180,
    g: 0.180,
    b: 0.314,
    a: 1.0,
}; // #2e2e50
/// Subtle border colour.
pub const BORDER: Color = Color {
    r: 0.227,
    g: 0.227,
    b: 0.361,
    a: 1.0,
}; // #3a3a5c

/// Primary accent -- active controls, play button, loop markers.
pub const ACCENT: Color = Color {
    r: 0.914,
    g: 0.271,
    b: 0.376,
    a: 1.0,
}; // #e94560
pub const ACCENT_HOVER: Color = Color {
    r: 1.0,
    g: 0.365,
    b: 0.463,
    a: 1.0,
};
/// Dimmed accent -- secondary / inactive states, reserved for future use.
#[allow(dead_code)]
pub const ACCENT_DIM: Color = Color {
    r: 0.059,
    g: 0.204,
    b: 0.376,
    a: 1.0,
}; // #0f3460

/// Primary text -- high contrast.
pub const TEXT: Color = Color {
    r: 0.918,
    g: 0.918,
    b: 0.918,
    a: 1.0,
}; // #eaeaea
/// Secondary text -- labels, captions, hints.
pub const TEXT_DIM: Color = Color {
    r: 0.533,
    g: 0.533,
    b: 0.667,
    a: 1.0,
}; // #8888aa

/// Active / enabled state (loop on, count-in on, playing).
pub const SUCCESS: Color = Color {
    r: 0.306,
    g: 0.800,
    b: 0.639,
    a: 1.0,
}; // #4ecca3
pub const DANGER: Color = Color {
    r: 0.914,
    g: 0.271,
    b: 0.271,
    a: 1.0,
};

// ---------------------------------------------------------------------------
// Global theme
// ---------------------------------------------------------------------------

pub fn app_theme() -> iced::Theme {
    use iced::theme::Palette;
    iced::Theme::custom(
        "Rehear".to_string(),
        Palette {
            background: BG,
            text: TEXT,
            primary: ACCENT,
            success: SUCCESS,
            danger: DANGER,
            warning: Color {
                r: 0.95,
                g: 0.70,
                b: 0.30,
                a: 1.0,
            },
        },
    )
}

// ---------------------------------------------------------------------------
// Container styles
// ---------------------------------------------------------------------------

pub fn root(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG)),
        ..Default::default()
    }
}

/// Raised panel / card with rounded corners and a subtle border.
pub fn card(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(CARD)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

/// Placeholder box shown when no album art has loaded.
pub fn art_placeholder(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

/// Accent-tinted fill for the loop region overlay bar.
pub fn loop_region_fill(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color { a: 0.45, ..ACCENT })),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// Button styles
// ---------------------------------------------------------------------------

/// Default / generic button.
pub fn btn(_theme: &iced::Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => button::Style {
            background: Some(Background::Color(SURFACE)),
            text_color: TEXT,
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        },
        button::Status::Hovered => button::Style {
            background: Some(Background::Color(CARD)),
            text_color: TEXT,
            border: Border {
                color: Color { a: 0.7, ..ACCENT },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        },
        button::Status::Pressed => button::Style {
            background: Some(Background::Color(Color {
                r: ACCENT.r * 0.25,
                g: ACCENT.g * 0.25,
                b: ACCENT.b * 0.25,
                a: 1.0,
            })),
            text_color: TEXT,
            border: Border {
                color: ACCENT,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        },
        button::Status::Disabled => button::Style {
            background: Some(Background::Color(Color { a: 0.25, ..SURFACE })),
            text_color: Color { a: 0.25, ..TEXT },
            border: Border {
                color: Color { a: 0.1, ..BORDER },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        },
    }
}

/// Primary action button -- play, load file.  Uses the accent colour.
pub fn btn_primary(_theme: &iced::Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => button::Style {
            background: Some(Background::Color(ACCENT)),
            text_color: Color::WHITE,
            border: Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        },
        button::Status::Hovered => button::Style {
            background: Some(Background::Color(ACCENT_HOVER)),
            text_color: Color::WHITE,
            border: Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        },
        button::Status::Pressed => button::Style {
            background: Some(Background::Color(Color {
                r: ACCENT.r * 0.80,
                g: ACCENT.g * 0.80,
                b: ACCENT.b * 0.80,
                a: 1.0,
            })),
            text_color: Color::WHITE,
            border: Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        },
        button::Status::Disabled => button::Style {
            background: Some(Background::Color(Color { a: 0.35, ..ACCENT })),
            text_color: Color {
                a: 0.4,
                ..Color::WHITE
            },
            border: Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        },
    }
}

/// Toggled-on button -- loop enabled, count-in enabled.  Uses the success colour.
pub fn btn_active(_theme: &iced::Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => button::Style {
            background: Some(Background::Color(Color { a: 0.15, ..SUCCESS })),
            text_color: SUCCESS,
            border: Border {
                color: SUCCESS,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        },
        button::Status::Hovered => button::Style {
            background: Some(Background::Color(Color { a: 0.25, ..SUCCESS })),
            text_color: SUCCESS,
            border: Border {
                color: SUCCESS,
                width: 1.5,
                radius: 6.0.into(),
            },
            ..Default::default()
        },
        button::Status::Pressed => button::Style {
            background: Some(Background::Color(Color { a: 0.35, ..SUCCESS })),
            text_color: SUCCESS,
            border: Border {
                color: SUCCESS,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        },
        button::Status::Disabled => btn(_theme, status),
    }
}

// ---------------------------------------------------------------------------
// Slider style
// ---------------------------------------------------------------------------

/// Accent-coloured slider: filled rail is the accent red, unfilled is surface.
pub fn slider_accent(_theme: &iced::Theme, _status: slider::Status) -> slider::Style {
    slider::Style {
        rail: slider::Rail {
            backgrounds: (Background::Color(ACCENT), Background::Color(SURFACE)),
            width: 3.0,
            border: Border {
                radius: 2.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 6.0 },
            background: Background::Color(ACCENT),
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    }
}

// ---------------------------------------------------------------------------
// Text input style
// ---------------------------------------------------------------------------

pub fn text_input_dark(_theme: &iced::Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(BG),
        border: Border {
            color: match status {
                text_input::Status::Focused { .. } => ACCENT,
                text_input::Status::Hovered => BORDER,
                _ => Color { a: 0.4, ..BORDER },
            },
            width: 1.0,
            radius: 6.0.into(),
        },
        icon: TEXT_DIM,
        placeholder: TEXT_DIM,
        value: TEXT,
        selection: Color { a: 0.35, ..ACCENT },
    }
}

// ---------------------------------------------------------------------------
// Pick list style
// ---------------------------------------------------------------------------

pub fn pick_list_dark(_theme: &iced::Theme, status: pick_list::Status) -> pick_list::Style {
    pick_list::Style {
        text_color: TEXT,
        placeholder_color: TEXT_DIM,
        handle_color: TEXT_DIM,
        background: Background::Color(match status {
            pick_list::Status::Hovered | pick_list::Status::Opened { .. } => CARD,
            _ => SURFACE,
        }),
        border: Border {
            color: match status {
                pick_list::Status::Opened { .. } => ACCENT,
                pick_list::Status::Hovered => BORDER,
                _ => Color { a: 0.4, ..BORDER },
            },
            width: 1.0,
            radius: 6.0.into(),
        },
    }
}

pub fn pick_list_menu(_theme: &iced::Theme) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        text_color: TEXT,
        background: Background::Color(CARD),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 6.0.into(),
        },
        selected_text_color: Color::WHITE,
        selected_background: Background::Color(ACCENT),
        shadow: Shadow::default(),
    }
}

// ---------------------------------------------------------------------------
// Text styles
// ---------------------------------------------------------------------------

pub fn text_dim(_theme: &iced::Theme) -> text::Style {
    text::Style {
        color: Some(TEXT_DIM),
    }
}

pub fn text_error(_theme: &iced::Theme) -> text::Style {
    text::Style {
        color: Some(DANGER),
    }
}

#[allow(dead_code)]
pub fn text_success(_theme: &iced::Theme) -> text::Style {
    text::Style {
        color: Some(SUCCESS),
    }
}

mod app;
mod config;
mod icons;
mod theme;
mod widgets;

use app::Rehear;
use tracing_subscriber::EnvFilter;

fn main() -> iced::Result {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("rehear=debug,info"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .with_level(true)
        .with_timer(tracing_subscriber::fmt::time::SystemTime)
        .init();

    let window = window_settings();

    iced::application(Rehear::new, Rehear::update, Rehear::view)
        .subscription(Rehear::subscription)
        .theme(rehear_theme)
        .title("Rehear")
        .window(window)
        .run()
}

fn rehear_theme(_: &Rehear) -> iced::Theme {
    theme::app_theme()
}

fn window_settings() -> iced::window::Settings {
    let mut s = iced::window::Settings::default();

    // On macOS: hide the titlebar and let content fill the full window so the
    // app looks like a seamless surface.  The native traffic-light buttons are
    // preserved by the OS; we just make the titlebar transparent and extend
    // the content view behind it.
    #[cfg(target_os = "macos")]
    {
        use iced::window::settings::PlatformSpecific;
        s.platform_specific = PlatformSpecific {
            title_hidden: true,
            titlebar_transparent: true,
            fullsize_content_view: true,
        };
    }

    s
}

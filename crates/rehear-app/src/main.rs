mod app;
mod config;
mod icons;
mod layout;
mod theme;
mod widgets;
mod window;

use app::Rehear;
use tracing_subscriber::EnvFilter;

fn main() -> iced::Result {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("rehear=debug,info"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .with_level(true)
        .with_timer(tracing_subscriber::fmt::time::SystemTime)
        .init();

    let window = window::window_settings();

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

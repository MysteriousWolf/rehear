mod app;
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

    iced::application(Rehear::new, Rehear::update, Rehear::view)
        .subscription(Rehear::subscription)
        .title("Rehear")
        .run()
}

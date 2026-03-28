mod app;

use app::Rehear;
use tracing_subscriber::EnvFilter;

fn main() -> iced::Result {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    iced::application(Rehear::new, Rehear::update, Rehear::view)
        .title("Rehear")
        .run()
}

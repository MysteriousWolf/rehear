/// Quick playback test for the audio engine.
///
/// Usage:
///   cargo run -p rehear-core --example play_file -- /path/to/song.mp3
///
/// Press Enter to stop early.

use std::path::PathBuf;
use std::time::Duration;

use rehear_core::{Engine, EngineCommand, PlaybackState};
use tracing::info;
use tracing_subscriber::EnvFilter;

fn main() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("rehear=debug,info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();

    let path: PathBuf = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            eprintln!("Usage: play_file <path>");
            std::process::exit(1);
        });

    let engine = Engine::new();
    let status_rx = engine.status_receiver();

    info!(path = %path.display(), "sending LoadFile");
    engine.send(EngineCommand::LoadFile(path));

    // Wait for the track to finish loading (duration becomes non-zero).
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        if std::time::Instant::now() > deadline {
            eprintln!("Timed out waiting for file to load.");
            return;
        }
        // Drain the status channel.
        let mut last = None;
        while let Ok(s) = status_rx.try_recv() {
            last = Some(s);
        }
        if let Some(s) = last {
            if s.duration > Duration::ZERO {
                let secs = s.duration.as_secs();
                info!(
                    duration = format!("{}:{:02}", secs / 60, secs % 60),
                    "track loaded"
                );
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    info!("starting playback -- press Enter to stop");
    engine.send(EngineCommand::Play);

    // Spawn a thread to wait for Enter.
    let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(1);
    std::thread::spawn(move || {
        let _ = std::io::stdin().read_line(&mut String::new());
        let _ = stop_tx.send(());
    });

    // Print position every second until stopped/ended.
    loop {
        // Check for Enter.
        if stop_rx.try_recv().is_ok() {
            engine.send(EngineCommand::Stop);
            info!("stopped by user");
            break;
        }

        // Drain status and print position.
        let mut last = None;
        while let Ok(s) = status_rx.try_recv() {
            last = Some(s);
        }
        if let Some(s) = last {
            let pos = s.position.as_secs();
            let dur = s.duration.as_secs();
            println!(
                "  {}:{:02} / {}:{:02}  [{:?}]",
                pos / 60,
                pos % 60,
                dur / 60,
                dur % 60,
                s.state,
            );
            if s.state == PlaybackState::Stopped && dur > 0 {
                info!("playback finished");
                break;
            }
        }

        std::thread::sleep(Duration::from_secs(1));
    }
}

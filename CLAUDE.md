# Rehear

> re-hear. rehearse. repeat.

A musician's practice workbench built in Rust with an Iced GUI.
Load songs (from YouTube via yt-dlp or local files), change pitch
and tempo independently, set loop points, and practice sections repeatedly.

## Architecture
- **Cargo workspace** with two crates:
  - `crates/rehear-core` (lib) -- audio engine, zero UI deps
  - `crates/rehear-app` (bin) -- Iced 0.14 GUI
- Audio engine runs on a dedicated thread, communicates with UI via
  `crossbeam-channel` (commands in, status out)
- Iced picks up status via `Subscription` polling the channel at ~30 Hz
- All heavy async work (yt-dlp, API calls, BPM detection) runs via
  `iced::Task` / tokio

## Tech Stack
- **GUI**: Iced 0.14 (Elm architecture: state, Message enum, update, view)
- **Audio decoding**: symphonia (pure Rust, no C deps)
- **Audio output**: cpal (CoreAudio/ALSA/WASAPI)
- **Pitch/tempo DSP**: rubberband via FFI (realtime mode)
- **BPM detection**: aubio via FFI, or a pure Rust alternative
- **YouTube**: yt-dlp subprocess (must be installed by user)
- **Spotify**: Web API for metadata only (key, BPM, track info)
- **Async runtime**: tokio

## Code Style
- Use `thiserror` for error types in core, `anyhow` in app
- Prefer `tracing` over `println!` for logging
- Keep audio engine thread free of allocations in the hot path
- Use `Arc<Vec<f32>>` for decoded audio buffers shared between threads
- All music theory types (Key, Note, Interval) go in `rehear-core::music`
- Message enum variants should be descriptive: `Message::SetTargetKey(Key)`
  not `Message::Key(Key)`
- No em dashes in any user-facing text or comments
- Prefer clear, concise comments

## Git Workflow
- Commit after every logical unit of work (a new feature, a bug fix, a phase)
- Write concise commit messages: imperative mood, no em dashes
- Never leave a session without committing completed work
- Do not commit broken or non-compiling code -- always `cargo check` first

## Build & Run
```sh
cargo run -p rehear-app           # run the app
cargo test -p rehear-core         # test audio engine
cargo clippy --workspace          # lint everything
cargo fmt --all                   # format
```

## External Dependencies (user-installed)
- `yt-dlp` -- required for YouTube support
- `rubberband` -- libubberband-dev / brew install rubberband
- Optional: `demucs` (Python) for stem separation

## UI & Assets

- Do not use emojis for UI elements. Use Solar Icons via `crates/rehear-app/src/icons.rs` for cross-platform consistency.
- Icons are vendored from https://github.com/saoudi-h/solar-icons (MIT License, Bold style). Only the SVGs actually used are committed.
- Default icon size: `20x20` px -- `svg(...).width(20).height(20)`.

**Adding a new icon:**
1. Find the icon in the Bold folder of https://github.com/saoudi-h/solar-icons
2. Download the SVG into `assets/solar/`.
3. Replace all `fill="#1C274C"` (or any hardcoded dark fill) with `fill="#ffffff"` to match the dark theme.
4. Add a constant to `crates/rehear-app/src/icons.rs`:
   ```rust
   pub const MY_ICON: &[u8] = include_bytes!("../../../assets/solar/my-icon.svg");
   ```
5. Use in views: `svg(svg::Handle::from_memory(icons::MY_ICON)).width(20).height(20)`

## Key Design Decisions
- Download-first (not streaming) for v1 -- simpler seeking and analysis
- Rubberband in realtime mode -- responsive to live slider changes
- Waveform rendered via Iced Canvas widget from pre-computed peaks
- Source key detection via Spotify API metadata + manual override
- Semitone shift auto-calculated as shortest path between source/target key

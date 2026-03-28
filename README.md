# Rehear

> re-hear. rehearse. repeat.

A musician's practice workbench built in Rust with an Iced GUI.
Load songs from YouTube or local files, change pitch and tempo
independently, set loop points, and drill sections at your own pace.

## Features

- Load audio from YouTube (via yt-dlp) or local files
- Independent pitch and tempo adjustment (preserving timbre)
- Set loop in/out points for section practice
- Configurable loop delay and count-in click track
- Source key detection via Spotify API + manual override
- Automatic semitone calculation for transposition

## Prerequisites

- [Rust toolchain](https://rustup.rs/) (stable, 2024 edition)
- [yt-dlp](https://github.com/yt-dlp/yt-dlp) -- required for YouTube support
- [rubberband](https://breakfastquay.com/rubberband/) -- required for pitch/tempo DSP
  - macOS: `brew install rubberband`
  - Debian/Ubuntu: `sudo apt install librubberband-dev`

Optional:
- [demucs](https://github.com/adefossez/demucs) (Python) -- stem separation

## Build

```sh
cargo build -p rehear-app
```

## Run

```sh
cargo run -p rehear-app
```

## Test

```sh
cargo test -p rehear-core
```

## Lint

```sh
cargo clippy --workspace
cargo fmt --all
```

## License

MIT

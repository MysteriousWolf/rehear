//! Solar icon constants (Bold style, vendored from 480design/solar-icon-set, MIT License).
//!
//! To add a new icon: drop the SVG into assets/solar/, then add a constant here.
//! Use in views: `svg(svg::Handle::from_memory(icons::MY_ICON)).width(20).height(20)`

pub const PLAY: &[u8] = include_bytes!("../../../assets/solar/play.svg");
pub const PAUSE: &[u8] = include_bytes!("../../../assets/solar/pause.svg");
pub const STOP: &[u8] = include_bytes!("../../../assets/solar/stop.svg");
pub const EXPORT: &[u8] = include_bytes!("../../../assets/solar/export.svg");
pub const FOLDER_OPEN: &[u8] = include_bytes!("../../../assets/solar/folder-open.svg");

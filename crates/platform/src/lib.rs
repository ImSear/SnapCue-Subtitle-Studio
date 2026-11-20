//! Platform integration (Windows): WASAPI audio via cpal, data paths
//! (`%APPDATA%`/`%LOCALAPPDATA%`), desktop capture (GDI), credentials
//! (Windows store) and global hotkeys (RegisterHotKey).
//!
//! The UI/`app` assembles the concrete implementations through the contracts
//! (`PlatformService`); this crate is the only one that touches native APIs.

pub mod audio;
pub mod capture;
pub mod fonts;
pub mod hotkeys;
pub mod locale;
pub mod monitors;
pub mod paths;
pub mod region_picker;
pub mod sysmem;
pub mod secrets;
pub mod windows_service;

pub use audio::{default_output_sample_rate, AudioPlayer};
pub use fonts::{collect_fonts, find_font, installed_fonts, missing_fonts, style_fonts};
pub use hotkeys::{Hotkey, HotkeyEvent, HotkeyManager};
pub use monitors::{monitor_at, physical_to_logical, logical_to_physical, MonitorInfo, Point, Rect};
pub use windows_service::WindowsPlatformService;

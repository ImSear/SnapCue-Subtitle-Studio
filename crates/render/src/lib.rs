//! Subtitle renderer with libass loaded at runtime.
//!
//! Implements `SubtitleRenderer` from contracts v1: it takes a packed RGBA `VideoFrame`
//! (stride == width * 4), the full ASS text and the time;
//! it returns a new frame with the subtitles blended in.
//!
//! Behaviour verified with tests:
//! - `ass_set_fonts(renderer, NULL, "Sans", AUTODETECT, NULL, update=true)`
//!   and `ass_set_font_scale(renderer, 1.0)` as in the usual libass usage
//!   (no fonts.conf is passed; with this bundle it auto-detects DirectWrite).
//! - `ass_set_frame_size` and `ass_set_storage_size` set to the video size.
//! - `ass_render_frame` takes milliseconds (not frame numbers).
//! - Blending of each `ASS_Image` with `k = mask_alpha * opacity / 255`.
//!
//! The DLL is not a build-time link: `LibassRenderer::new()` locates
//! `libass-9.dll` (variable `SNAPCUE_LIBASS_DLL`, next to the executable or the
//! bundle `runtime/downloads/libass-0.17.5-ucrt64/x64`) and fails with a clear message
//! if it does not exist. The bundle is provisioned with
//! `scripts/fetch-libass-msys2.ps1` (official MSYS2 packages, licenses
//! included; review before distributing).

mod ffi;
mod renderer;

pub use ffi::{
    adjacent_fontconfig_conf, discover_libass, version_string, ASS_FONTPROVIDER_AUTODETECT,
    ASS_FONTPROVIDER_CORETEXT, ASS_FONTPROVIDER_DIRECTWRITE, ASS_FONTPROVIDER_FONTCONFIG,
};
pub use renderer::{FontProvider, LibassRenderer, RenderOptions};

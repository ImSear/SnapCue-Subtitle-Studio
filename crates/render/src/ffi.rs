//! FFI bindings to libass loaded at runtime with `libloading`.
//!
//! There is no link at build time: the process starts without the DLL, and
//! `LibassRenderer::new` fails with a clear message if it cannot find it.
//! API subset verified against `ass/ass.h` of libass 0.17 and the usual
//! libass usage.

use libloading::Library;
#[cfg(windows)]
use libloading::os::windows::{Library as OsLibrary, LOAD_WITH_ALTERED_SEARCH_PATH};
use snapcue_contracts::{error, tf, Result};
use std::{
    ffi::{c_char, c_int},
    path::{Path, PathBuf},
};

/// Loads a DLL, resolving its dependencies in the DLL's own directory.
/// `libloading` 0.9 uses `LoadLibraryExW` with flags=0 in `Library::new`,
/// which only looks for dependencies in the executable's directory, system32,
/// the current directory and `PATH`; since the libass bundle has 30+ sibling DLLs,
/// without this flag the load fails with `ERROR_MOD_NOT_FOUND` (126).
/// `LOAD_WITH_ALTERED_SEARCH_PATH` requires an absolute path.
fn load_library(path: &Path) -> std::result::Result<Library, libloading::Error> {
    #[cfg(windows)]
    {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };
        // SAFETY: absolute path and valid flags; the libloading contract
        // requires using the symbols with the correct signatures (done in `load`).
        unsafe { OsLibrary::load_with_flags(&absolute, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map(|library| library.into())
    }
    #[cfg(not(windows))]
    {
        // SAFETY: same contract as above.
        unsafe { Library::new(path) }
    }
}

/// Font provider passed to `ass_set_fonts` (enum of `ass_types.h`).
pub const ASS_FONTPROVIDER_AUTODETECT: c_int = 1;
pub const ASS_FONTPROVIDER_CORETEXT: c_int = 2;
pub const ASS_FONTPROVIDER_FONTCONFIG: c_int = 3;
pub const ASS_FONTPROVIDER_DIRECTWRITE: c_int = 4;

/// Minimum accepted version (0.13.0) for the modern signature of `ass_set_fonts`
/// (parameters `config` and `update`) of the current API.
pub const MIN_VERSION: c_int = 0x01300000;

#[repr(C)]
pub struct ASS_Library {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ASS_Renderer {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ASS_Track {
    _private: [u8; 0],
}

/// `ASS_Image` from `ass_types.h`: linked list of monochrome alpha masks.
#[repr(C)]
pub struct ASS_Image {
    pub w: c_int,
    pub h: c_int,
    pub stride: c_int,
    pub bitmap: *const u8,
    pub color: u32,
    pub dst_x: c_int,
    pub dst_y: c_int,
    pub next: *mut ASS_Image,
    pub type_: c_int,
}

type AssLibraryInit = unsafe extern "C" fn() -> *mut ASS_Library;
type AssLibraryDone = unsafe extern "C" fn(*mut ASS_Library);
type AssLibraryVersion = unsafe extern "C" fn() -> c_int;
type AssRendererInit = unsafe extern "C" fn(*mut ASS_Library) -> *mut ASS_Renderer;
type AssRendererDone = unsafe extern "C" fn(*mut ASS_Renderer);
type AssSetFonts =
    unsafe extern "C" fn(*mut ASS_Renderer, *const c_char, *const c_char, c_int, *const c_char, c_int);
type AssSetFontScale = unsafe extern "C" fn(*mut ASS_Renderer, f64);
type AssSetFrameSize = unsafe extern "C" fn(*mut ASS_Renderer, c_int, c_int);
type AssSetStorageSize = unsafe extern "C" fn(*mut ASS_Renderer, c_int, c_int);
type AssReadMemory =
    unsafe extern "C" fn(*mut ASS_Library, *mut c_char, usize, *const c_char) -> *mut ASS_Track;
type AssFreeTrack = unsafe extern "C" fn(*mut ASS_Track);
type AssRenderFrame =
    unsafe extern "C" fn(*mut ASS_Renderer, *mut ASS_Track, i64, *mut c_int) -> *mut ASS_Image;

pub struct LibassApi {
    _library: Library,
    pub library_init: AssLibraryInit,
    pub library_done: AssLibraryDone,
    pub renderer_init: AssRendererInit,
    pub renderer_done: AssRendererDone,
    pub set_fonts: AssSetFonts,
    pub set_font_scale: AssSetFontScale,
    pub set_frame_size: AssSetFrameSize,
    pub set_storage_size: AssSetStorageSize,
    pub read_memory: AssReadMemory,
    pub free_track: AssFreeTrack,
    pub render_frame: AssRenderFrame,
    /// Raw version returned by `ass_library_version`.
    pub version: c_int,
}

impl LibassApi {
    /// Loads `libass-9.dll` from an explicit path and binds the symbols.
    /// Uses `LOAD_WITH_ALTERED_SEARCH_PATH` (see `load_library`) so that the
    /// sibling DLLs of the bundle resolve as libass dependencies.
    pub fn load(path: &Path) -> Result<Self> {
        unsafe {
            let library = load_library(path).map_err(|e| {
                error(tf!("No se pudo cargar libass '{path}': {e}", path = path.display(), e = e))
            })?;
            macro_rules! bind {
                ($name:literal, $ty:ty) => {
                    *library
                        .get::<$ty>(concat!($name, "\0").as_bytes())
                        .map_err(|e| {
                            error(tf!(
                                "libass no exporta {name} ({path}): {e}",
                                name = $name,
                                path = path.display(),
                                e = e
                            ))
                        })?
                };
            }
            let library_version: AssLibraryVersion =
                bind!("ass_library_version", unsafe extern "C" fn() -> c_int);
            let version = library_version();
            if version < MIN_VERSION {
                return Err(error(tf!(
                    "libass incompatible: se requiere >= 0.13 (0x01300000), se cargó {version}",
                    version = version_string(version)
                )));
            }
            Ok(LibassApi {
                library_init: bind!("ass_library_init", unsafe extern "C" fn() -> *mut ASS_Library),
                library_done: bind!("ass_library_done", unsafe extern "C" fn(*mut ASS_Library)),
                renderer_init: bind!(
                    "ass_renderer_init",
                    unsafe extern "C" fn(*mut ASS_Library) -> *mut ASS_Renderer
                ),
                renderer_done: bind!("ass_renderer_done", unsafe extern "C" fn(*mut ASS_Renderer)),
                set_fonts: bind!(
                    "ass_set_fonts",
                    unsafe extern "C" fn(
                        *mut ASS_Renderer,
                        *const c_char,
                        *const c_char,
                        c_int,
                        *const c_char,
                        c_int,
                    )
                ),
                set_font_scale: bind!(
                    "ass_set_font_scale",
                    unsafe extern "C" fn(*mut ASS_Renderer, f64)
                ),
                set_frame_size: bind!(
                    "ass_set_frame_size",
                    unsafe extern "C" fn(*mut ASS_Renderer, c_int, c_int)
                ),
                set_storage_size: bind!(
                    "ass_set_storage_size",
                    unsafe extern "C" fn(*mut ASS_Renderer, c_int, c_int)
                ),
                read_memory: bind!(
                    "ass_read_memory",
                    unsafe extern "C" fn(
                        *mut ASS_Library,
                        *mut c_char,
                        usize,
                        *const c_char,
                    ) -> *mut ASS_Track
                ),
                free_track: bind!("ass_free_track", unsafe extern "C" fn(*mut ASS_Track)),
                render_frame: bind!(
                    "ass_render_frame",
                    unsafe extern "C" fn(
                        *mut ASS_Renderer,
                        *mut ASS_Track,
                        i64,
                        *mut c_int,
                    ) -> *mut ASS_Image
                ),
                version,
                _library: library,
            })
        }
    }
}

/// Formats the libass version. The integer uses decimal digits packed
/// in nibbles: `0x01704000` = 0.17.4 (as reported by `ass_library_version`).
pub fn version_string(version: c_int) -> String {
    let minor = nibble_decimal((version >> 20) as u32 & 0xFF);
    let patch = nibble_decimal((version >> 12) as u32 & 0xFF);
    format!("0.{minor}.{patch}")
}
fn nibble_decimal(byte: u32) -> u32 {
    ((byte >> 4) * 10) + (byte & 0xF)
}

/// Looks for `libass-9.dll` without linking: an explicit environment variable, next
/// to the executable and, last, the repository's development bundle.
pub fn discover_libass() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("SNAPCUE_LIBASS_DLL") {
        let candidate = PathBuf::from(explicit);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["libass-9.dll", "runtime/libass-9.dll"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("downloads")
        .join("libass-0.17.5-ucrt64")
        .join("x64")
        .join("libass-9.dll");
    if dev.is_file() {
        return Some(dev);
    }
    None
}

/// Looks for the bundle's `fonts.conf` next to the DLL (`../etc/fonts` or `../../etc/fonts`).
pub fn adjacent_fontconfig_conf(dll: &Path) -> Option<PathBuf> {
    let dir = dll.parent()?;
    for rel in ["etc/fonts/fonts.conf", "../etc/fonts/fonts.conf"] {
        let candidate = dir.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_string_decodes_packed_decimal() {
        assert_eq!(version_string(0x01704000), "0.17.4");
        assert_eq!(version_string(0x01502000), "0.15.2");
        assert_eq!(version_string(0x01300000), "0.13.0");
    }

    #[test]
    fn min_version_matches_string() {
        assert!(MIN_VERSION == 0x01300000);
    }

    #[test]
    fn adjacent_conf_is_none_for_missing_dll() {
        assert!(adjacent_fontconfig_conf(Path::new("Z:/no/existe/libass-9.dll")).is_none());
    }

    #[test]
    fn missing_dll_reports_path_and_fails() {
        let err = LibassApi::load(Path::new("Z:/no/existe/libass-9.dll"))
            .err()
            .expect("no debe cargar una DLL inexistente");
        let msg = err.to_string();
        assert!(msg.contains("libass-9.dll"), "mensaje inesperado: {msg}");
    }
}

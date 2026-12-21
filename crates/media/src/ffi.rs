//! FFMS2 (v5) ABI bound at runtime with `libloading`.
//!
//! FFMS2 is not linked at build time: the process loads `ffms2.dll` on demand so
//! the application can start, and report a clear error, when the library is
//! missing. Struct layouts mirror `ffms.h` byte-for-byte (`#[repr(C)]`); only the
//! symbols actually used are bound.

use libloading::Library;
use snapcue_contracts::{error, tf, Result};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// ffms.h constants (see runtime/downloads/ffms2-5.0-msvc/include/ffms.h).
pub const FFMS_ERROR_CANCELLED: c_int = 10;
pub const FFMS_IEH_STOP_TRACK: c_int = 2;
pub const FFMS_SEEK_NORMAL: c_int = 1;
pub const FFMS_TYPE_VIDEO: c_int = 0;
pub const FFMS_TYPE_AUDIO: c_int = 1;
pub const FFMS_FMT_FLT: c_int = 3;
/// Color range `FFMS_CR_JPEG` (full range, 0-255 in 8 bits).
pub const FFMS_CR_JPEG: c_int = 2;
pub const FFMS_DELAY_FIRST_VIDEO_TRACK: c_int = -1;
pub const FFMS_RESIZER_BILINEAR: c_int = 2;
pub const FFMS_RESIZER_BICUBIC: c_int = 4;
pub const FFMS_LOG_ERROR: c_int = 16;
pub const FFMS_VERSION_MAJOR: c_int = 5;

#[repr(C)]
pub struct FFMS_ErrorInfo {
    pub error_type: c_int,
    pub sub_type: c_int,
    pub buffer_size: c_int,
    pub buffer: *mut c_char,
}

#[repr(C)]
pub struct FFMS_TrackTimeBase {
    pub num: i64,
    pub den: i64,
}

#[repr(C)]
pub struct FFMS_FrameInfo {
    pub pts: i64,
    pub repeat_pict: c_int,
    pub key_frame: c_int,
    pub original_pts: i64,
}

/// Mirrors `FFMS_Frame`. Field order and padding must not be altered.
#[repr(C)]
pub struct FFMS_Frame {
    pub data: [*const u8; 4],
    pub linesize: [c_int; 4],
    pub encoded_width: c_int,
    pub encoded_height: c_int,
    pub encoded_pixel_format: c_int,
    pub scaled_width: c_int,
    pub scaled_height: c_int,
    pub converted_pixel_format: c_int,
    pub key_frame: c_int,
    pub repeat_pict: c_int,
    pub interlaced_frame: c_int,
    pub top_field_first: c_int,
    pub pict_type: c_char,
    pub color_space: c_int,
    pub color_range: c_int,
    pub color_primaries: c_int,
    pub transfer_characteristics: c_int,
    pub chroma_location: c_int,
    pub has_mastering_display_primaries: c_int,
    pub mastering_display_primaries_x: [f64; 3],
    pub mastering_display_primaries_y: [f64; 3],
    pub mastering_display_white_point_x: f64,
    pub mastering_display_white_point_y: f64,
    pub has_mastering_display_luminance: c_int,
    pub mastering_display_min_luminance: f64,
    pub mastering_display_max_luminance: f64,
    pub has_content_light_level: c_int,
    pub content_light_level_max: u32,
    pub content_light_level_average: u32,
    pub dolby_vision_rpu: *mut u8,
    pub dolby_vision_rpu_size: c_int,
    pub hdr10_plus: *mut u8,
    pub hdr10_plus_size: c_int,
}

/// Mirrors `FFMS_VideoProperties`.
#[repr(C)]
pub struct FFMS_VideoProperties {
    pub fps_denominator: c_int,
    pub fps_numerator: c_int,
    pub rff_denominator: c_int,
    pub rff_numerator: c_int,
    pub num_frames: c_int,
    pub sar_num: c_int,
    pub sar_den: c_int,
    pub crop_top: c_int,
    pub crop_bottom: c_int,
    pub crop_left: c_int,
    pub crop_right: c_int,
    pub top_field_first: c_int,
    pub color_space: c_int,
    pub color_range: c_int,
    pub first_time: f64,
    pub last_time: f64,
    pub rotation: c_int,
    pub stereo3d_type: c_int,
    pub stereo3d_flags: c_int,
    pub last_end_time: f64,
    pub has_mastering_display_primaries: c_int,
    pub mastering_display_primaries_x: [f64; 3],
    pub mastering_display_primaries_y: [f64; 3],
    pub mastering_display_white_point_x: f64,
    pub mastering_display_white_point_y: f64,
    pub has_mastering_display_luminance: c_int,
    pub mastering_display_min_luminance: f64,
    pub mastering_display_max_luminance: f64,
    pub has_content_light_level: c_int,
    pub content_light_level_max: u32,
    pub content_light_level_average: u32,
    pub flip: c_int,
}

/// Mirrors `FFMS_AudioProperties`.
#[repr(C)]
pub struct FFMS_AudioProperties {
    pub sample_format: c_int,
    pub sample_rate: c_int,
    pub bits_per_sample: c_int,
    pub channels: c_int,
    pub channel_layout: i64,
    pub num_samples: i64,
    pub first_time: f64,
    pub last_time: f64,
    pub last_end_time: f64,
}

/// Mirrors `FFMS_ResampleOptions`.
#[repr(C)]
pub struct FFMS_ResampleOptions {
    pub channel_layout: i64,
    pub sample_format: c_int,
    pub sample_rate: c_int,
    pub mixing_coefficient_type: c_int,
    pub center_mix_level: f64,
    pub surround_mix_level: f64,
    pub lfe_mix_level: f64,
    pub normalize: c_int,
    pub force_resample: c_int,
    pub resample_filter_size: c_int,
    pub resample_phase_shift: c_int,
    pub linear_interpolation: c_int,
    pub cutoff_frequency_ratio: f64,
    pub matrixed_stereo_encoding: c_int,
    pub filter_type: c_int,
    pub kaiser_beta: c_int,
    pub dither_method: c_int,
}

#[repr(C)]
pub struct FFMS_Index {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct FFMS_Indexer {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct FFMS_Track {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct FFMS_VideoSource {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct FFMS_AudioSource {
    _opaque: [u8; 0],
}

pub type TIndexCallback = unsafe extern "C" fn(i64, i64, *mut c_void) -> c_int;

/// Owned error-info buffer for a single FFMS2 call. Boxed so that the internal
/// pointer stays valid while the struct is moved.
pub struct FfmsErrorInfo {
    inner: Box<Inner>,
}
struct Inner {
    info: FFMS_ErrorInfo,
    message: [c_char; 1024],
}
impl FfmsErrorInfo {
    pub fn new() -> Self {
        let mut inner = Box::new(Inner {
            info: FFMS_ErrorInfo {
                error_type: 0,
                sub_type: 0,
                buffer_size: 1024,
                buffer: std::ptr::null_mut(),
            },
            message: [0; 1024],
        });
        inner.info.buffer = inner.message.as_mut_ptr();
        Self { inner }
    }
    pub fn as_mut_ptr(&mut self) -> *mut FFMS_ErrorInfo {
        &mut self.inner.info
    }
    pub fn error_type(&self) -> c_int {
        self.inner.info.error_type
    }
    pub fn sub_type(&self) -> c_int {
        self.inner.info.sub_type
    }
    pub fn message(&self) -> String {
        let text = unsafe { CStr::from_ptr(self.inner.message.as_ptr()) };
        text.to_string_lossy().into_owned()
    }
    /// Maps a failed FFMS2 call to a contract error, preserving cancellation.
    pub fn to_error(&self, context: &str) -> snapcue_contracts::Error {
        if self.error_type() == FFMS_ERROR_CANCELLED {
            return snapcue_contracts::Error::Cancelled;
        }
        let message = self.message();
        if message.is_empty() {
            error(format!("{context} (FFMS2 tipo {}/{} sin mensaje)", self.error_type(), self.sub_type()))
        } else {
            error(format!("{context}: {message}"))
        }
    }
}
impl Default for FfmsErrorInfo {
    fn default() -> Self {
        Self::new()
    }
}

/// Function table of `ffms2.dll`, kept alive by the library handle.
///
/// The handle is never released (`ManuallyDrop`): `FFMS_Init` runs once per process, so
/// unloading the DLL when the last service is dropped and loading it again later would
/// leave the fresh copy uninitialised (intermittent access violations).
pub struct FfmsApi {
    _library: std::mem::ManuallyDrop<Library>,
    pub init: unsafe extern "C" fn(c_int, c_int),
    pub get_version: unsafe extern "C" fn() -> c_int,
    pub set_log_level: unsafe extern "C" fn(c_int),
    pub create_indexer: unsafe extern "C" fn(*const c_char, *mut FFMS_ErrorInfo) -> *mut FFMS_Indexer,
    pub do_indexing2:
        unsafe extern "C" fn(*mut FFMS_Indexer, c_int, *mut FFMS_ErrorInfo) -> *mut FFMS_Index,
    pub cancel_indexing: unsafe extern "C" fn(*mut FFMS_Indexer),
    pub track_type_index_settings:
        unsafe extern "C" fn(*mut FFMS_Indexer, c_int, c_int, c_int),
    pub set_progress_callback:
        unsafe extern "C" fn(*mut FFMS_Indexer, TIndexCallback, *mut c_void),
    pub get_num_tracks_i: unsafe extern "C" fn(*mut FFMS_Indexer) -> c_int,
    pub get_track_type_i: unsafe extern "C" fn(*mut FFMS_Indexer, c_int) -> c_int,
    pub get_codec_name_i: unsafe extern "C" fn(*mut FFMS_Indexer, c_int) -> *const c_char,
    pub read_index: unsafe extern "C" fn(*const c_char, *mut FFMS_ErrorInfo) -> *mut FFMS_Index,
    pub write_index:
        unsafe extern "C" fn(*const c_char, *mut FFMS_Index, *mut FFMS_ErrorInfo) -> c_int,
    pub index_belongs_to_file:
        unsafe extern "C" fn(*mut FFMS_Index, *const c_char, *mut FFMS_ErrorInfo) -> c_int,
    pub destroy_index: unsafe extern "C" fn(*mut FFMS_Index),
    pub get_first_indexed_track_of_type:
        unsafe extern "C" fn(*mut FFMS_Index, c_int, *mut FFMS_ErrorInfo) -> c_int,
    pub get_track_from_index: unsafe extern "C" fn(*mut FFMS_Index, c_int) -> *mut FFMS_Track,
    pub get_track_type: unsafe extern "C" fn(*mut FFMS_Track) -> c_int,
    pub get_num_frames: unsafe extern "C" fn(*mut FFMS_Track) -> c_int,
    pub get_frame_info: unsafe extern "C" fn(*mut FFMS_Track, c_int) -> *const FFMS_FrameInfo,
    pub get_time_base: unsafe extern "C" fn(*mut FFMS_Track) -> *const FFMS_TrackTimeBase,
    pub create_video_source: unsafe extern "C" fn(
        *const c_char,
        c_int,
        *mut FFMS_Index,
        c_int,
        c_int,
        *mut FFMS_ErrorInfo,
    ) -> *mut FFMS_VideoSource,
    pub destroy_video_source: unsafe extern "C" fn(*mut FFMS_VideoSource),
    pub get_video_properties:
        unsafe extern "C" fn(*mut FFMS_VideoSource) -> *const FFMS_VideoProperties,
    pub get_frame: unsafe extern "C" fn(
        *mut FFMS_VideoSource,
        c_int,
        *mut FFMS_ErrorInfo,
    ) -> *const FFMS_Frame,
    pub reset_output: Option<unsafe extern "C" fn(*mut FFMS_VideoSource)>,
    pub set_output_format_v2: unsafe extern "C" fn(
        *mut FFMS_VideoSource,
        *const c_int,
        c_int,
        c_int,
        c_int,
        *mut FFMS_ErrorInfo,
    ) -> c_int,
    pub get_track_from_video: unsafe extern "C" fn(*mut FFMS_VideoSource) -> *mut FFMS_Track,
    pub create_audio_source: unsafe extern "C" fn(
        *const c_char,
        c_int,
        *mut FFMS_Index,
        c_int,
        *mut FFMS_ErrorInfo,
    ) -> *mut FFMS_AudioSource,
    pub destroy_audio_source: unsafe extern "C" fn(*mut FFMS_AudioSource),
    pub get_audio_properties:
        unsafe extern "C" fn(*mut FFMS_AudioSource) -> *const FFMS_AudioProperties,
    pub create_resample_options:
        unsafe extern "C" fn(*mut FFMS_AudioSource) -> *mut FFMS_ResampleOptions,
    pub set_output_format_a: unsafe extern "C" fn(
        *mut FFMS_AudioSource,
        *const FFMS_ResampleOptions,
        *mut FFMS_ErrorInfo,
    ) -> c_int,
    pub destroy_resample_options: unsafe extern "C" fn(*mut FFMS_ResampleOptions),
    pub get_audio:
        unsafe extern "C" fn(*mut FFMS_AudioSource, *mut c_void, i64, i64, *mut FFMS_ErrorInfo)
            -> c_int,
    pub get_pix_fmt: unsafe extern "C" fn(*const c_char) -> c_int,
    /// Optional: sets the matrix and range that FFMS2 uses when converting to RGB. It is only
    /// bound if the DLL exports it, so as not to prevent loading older builds.
    pub set_input_format_v: Option<
        unsafe extern "C" fn(*mut FFMS_VideoSource, c_int, c_int, c_int, *mut FFMS_ErrorInfo) -> c_int,
    >,
}

static FFMS_INIT: OnceLock<()> = OnceLock::new();

impl FfmsApi {
    /// Loads `ffms2.dll` from an explicit path and binds the used symbols.
    pub fn load(path: &Path) -> Result<Self> {
        unsafe {
            let library = Library::new(path).map_err(|e| {
                error(format!("No se pudo cargar FFMS2 '{}': {e}", path.display()))
            })?;
            macro_rules! bind {
                ($name:literal, $ty:ty) => {
                    *library
                        .get::<$ty>(concat!($name, "\0").as_bytes())
                        .map_err(|e| {
                            error(format!("FFMS2 no exporta {} ({}): {e}", $name, path.display()))
                        })?
                };
            }
            let api = FfmsApi {
                init: bind!("FFMS_Init", unsafe extern "C" fn(c_int, c_int)),
                get_version: bind!("FFMS_GetVersion", unsafe extern "C" fn() -> c_int),
                set_log_level: bind!("FFMS_SetLogLevel", unsafe extern "C" fn(c_int)),
                create_indexer: bind!(
                    "FFMS_CreateIndexer",
                    unsafe extern "C" fn(*const c_char, *mut FFMS_ErrorInfo) -> *mut FFMS_Indexer
                ),
                do_indexing2: bind!(
                    "FFMS_DoIndexing2",
                    unsafe extern "C" fn(*mut FFMS_Indexer, c_int, *mut FFMS_ErrorInfo) -> *mut FFMS_Index
                ),
                cancel_indexing: bind!(
                    "FFMS_CancelIndexing",
                    unsafe extern "C" fn(*mut FFMS_Indexer)
                ),
                track_type_index_settings: bind!(
                    "FFMS_TrackTypeIndexSettings",
                    unsafe extern "C" fn(*mut FFMS_Indexer, c_int, c_int, c_int)
                ),
                set_progress_callback: bind!(
                    "FFMS_SetProgressCallback",
                    unsafe extern "C" fn(*mut FFMS_Indexer, TIndexCallback, *mut c_void)
                ),
                get_num_tracks_i: bind!(
                    "FFMS_GetNumTracksI",
                    unsafe extern "C" fn(*mut FFMS_Indexer) -> c_int
                ),
                get_track_type_i: bind!(
                    "FFMS_GetTrackTypeI",
                    unsafe extern "C" fn(*mut FFMS_Indexer, c_int) -> c_int
                ),
                get_codec_name_i: bind!(
                    "FFMS_GetCodecNameI",
                    unsafe extern "C" fn(*mut FFMS_Indexer, c_int) -> *const c_char
                ),
                read_index: bind!(
                    "FFMS_ReadIndex",
                    unsafe extern "C" fn(*const c_char, *mut FFMS_ErrorInfo) -> *mut FFMS_Index
                ),
                write_index: bind!(
                    "FFMS_WriteIndex",
                    unsafe extern "C" fn(*const c_char, *mut FFMS_Index, *mut FFMS_ErrorInfo) -> c_int
                ),
                index_belongs_to_file: bind!(
                    "FFMS_IndexBelongsToFile",
                    unsafe extern "C" fn(*mut FFMS_Index, *const c_char, *mut FFMS_ErrorInfo) -> c_int
                ),
                destroy_index: bind!("FFMS_DestroyIndex", unsafe extern "C" fn(*mut FFMS_Index)),
                get_first_indexed_track_of_type: bind!(
                    "FFMS_GetFirstIndexedTrackOfType",
                    unsafe extern "C" fn(*mut FFMS_Index, c_int, *mut FFMS_ErrorInfo) -> c_int
                ),
                get_track_from_index: bind!(
                    "FFMS_GetTrackFromIndex",
                    unsafe extern "C" fn(*mut FFMS_Index, c_int) -> *mut FFMS_Track
                ),
                get_track_type: bind!(
                    "FFMS_GetTrackType",
                    unsafe extern "C" fn(*mut FFMS_Track) -> c_int
                ),
                get_num_frames: bind!(
                    "FFMS_GetNumFrames",
                    unsafe extern "C" fn(*mut FFMS_Track) -> c_int
                ),
                get_frame_info: bind!(
                    "FFMS_GetFrameInfo",
                    unsafe extern "C" fn(*mut FFMS_Track, c_int) -> *const FFMS_FrameInfo
                ),
                get_time_base: bind!(
                    "FFMS_GetTimeBase",
                    unsafe extern "C" fn(*mut FFMS_Track) -> *const FFMS_TrackTimeBase
                ),
                create_video_source: bind!(
                    "FFMS_CreateVideoSource",
                    unsafe extern "C" fn(
                        *const c_char,
                        c_int,
                        *mut FFMS_Index,
                        c_int,
                        c_int,
                        *mut FFMS_ErrorInfo
                    ) -> *mut FFMS_VideoSource
                ),
                destroy_video_source: bind!(
                    "FFMS_DestroyVideoSource",
                    unsafe extern "C" fn(*mut FFMS_VideoSource)
                ),
                get_video_properties: bind!(
                    "FFMS_GetVideoProperties",
                    unsafe extern "C" fn(*mut FFMS_VideoSource) -> *const FFMS_VideoProperties
                ),
                get_frame: bind!(
                    "FFMS_GetFrame",
                    unsafe extern "C" fn(
                        *mut FFMS_VideoSource,
                        c_int,
                        *mut FFMS_ErrorInfo
                    ) -> *const FFMS_Frame
                ),
                reset_output: library.get::<unsafe extern "C" fn(*mut FFMS_VideoSource)>(
                    b"FFMS_ResetOutputFormatV\0"
                ).ok().map(|f| *f),
                set_output_format_v2: bind!(
                    "FFMS_SetOutputFormatV2",
                    unsafe extern "C" fn(
                        *mut FFMS_VideoSource,
                        *const c_int,
                        c_int,
                        c_int,
                        c_int,
                        *mut FFMS_ErrorInfo
                    ) -> c_int
                ),
                get_track_from_video: bind!(
                    "FFMS_GetTrackFromVideo",
                    unsafe extern "C" fn(*mut FFMS_VideoSource) -> *mut FFMS_Track
                ),
                create_audio_source: bind!(
                    "FFMS_CreateAudioSource",
                    unsafe extern "C" fn(
                        *const c_char,
                        c_int,
                        *mut FFMS_Index,
                        c_int,
                        *mut FFMS_ErrorInfo
                    ) -> *mut FFMS_AudioSource
                ),
                destroy_audio_source: bind!(
                    "FFMS_DestroyAudioSource",
                    unsafe extern "C" fn(*mut FFMS_AudioSource)
                ),
                get_audio_properties: bind!(
                    "FFMS_GetAudioProperties",
                    unsafe extern "C" fn(*mut FFMS_AudioSource) -> *const FFMS_AudioProperties
                ),
                create_resample_options: bind!(
                    "FFMS_CreateResampleOptions",
                    unsafe extern "C" fn(*mut FFMS_AudioSource) -> *mut FFMS_ResampleOptions
                ),
                set_output_format_a: bind!(
                    "FFMS_SetOutputFormatA",
                    unsafe extern "C" fn(
                        *mut FFMS_AudioSource,
                        *const FFMS_ResampleOptions,
                        *mut FFMS_ErrorInfo
                    ) -> c_int
                ),
                destroy_resample_options: bind!(
                    "FFMS_DestroyResampleOptions",
                    unsafe extern "C" fn(*mut FFMS_ResampleOptions)
                ),
                get_audio: bind!(
                    "FFMS_GetAudio",
                    unsafe extern "C" fn(
                        *mut FFMS_AudioSource,
                        *mut c_void,
                        i64,
                        i64,
                        *mut FFMS_ErrorInfo
                    ) -> c_int
                ),
                get_pix_fmt: bind!(
                    "FFMS_GetPixFmt",
                    unsafe extern "C" fn(*const c_char) -> c_int
                ),
                set_input_format_v: library
                    .get::<unsafe extern "C" fn(
                        *mut FFMS_VideoSource,
                        c_int,
                        c_int,
                        c_int,
                        *mut FFMS_ErrorInfo,
                    ) -> c_int>(b"FFMS_SetInputFormatV\0")
                    .ok()
                    .map(|symbol| *symbol),
                _library: std::mem::ManuallyDrop::new(library),
            };
            let version = (api.get_version)();
            if version >> 24 != FFMS_VERSION_MAJOR {
                return Err(error(tf!(
                    "FFMS2 incompatible: se esperaba la serie 5, se cargó versión {major}.{minor}.{patch}",
                    major = version >> 24,
                    minor = (version >> 16) & 0xff,
                    patch = (version >> 8) & 0xff
                )));
            }
            FFMS_INIT.get_or_init(|| {
                (api.init)(0, 0);
                (api.set_log_level)(FFMS_LOG_ERROR);
            });
            Ok(api)
        }
    }
}

/// Locates `ffms2.dll` without linking: explicit environment variable first,
/// then next to the running executable, then the development checkout layout.
pub fn discover_dll() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("SNAPCUE_FFMS2_DLL") {
        let candidate = PathBuf::from(explicit);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("ffms2.dll");
            if candidate.is_file() {
                return Some(candidate);
            }
            let candidate = dir.join("runtime").join("ffms2.dll");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("downloads")
        .join("ffms2-5.0-msvc")
        .join("x64")
        .join("ffms2.dll");
    if dev.is_file() {
        return Some(dev);
    }
    None
}

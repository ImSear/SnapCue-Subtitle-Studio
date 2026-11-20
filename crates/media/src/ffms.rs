//! `MediaService` backed by FFMS2.
//!
//! Behaviour follows the FFMS2 API conventions:
//! index reuse is validated with `FFMS_IndexBelongsToFile`, video output is
//! converted to a single packed RGBA buffer with flip/rotation
//! post-processing, timecodes come from per-frame PTS (VFR safe) and audio is
//! requested as interleaved `f32` with `FFMS_DELAY_FIRST_VIDEO_TRACK`.

use crate::cache::FrameCache;
use crate::ffi::{
    self, discover_dll, FfmsApi, FfmsErrorInfo, FFMS_AudioSource, FFMS_Frame, FFMS_FrameInfo,
    FFMS_Index, FFMS_Indexer, FFMS_TrackTimeBase, FFMS_VideoSource,
};
use crate::hdr::{self, Conversion};
use crate::pcm::MappedPcm;
use crate::resample::{resample_into, resampled_len};
use searsub_contracts::{
    error, preview_size, t, AudioBuffer, AudioSamples, Cancellation, ColorInfo, HdrKind, MediaInfo,
    MediaService, Result, Time, TrackInfo, VideoFrame, UNSPECIFIED,
};
use std::ffi::{c_int, c_void, CStr, CString};
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Frames kept in RAM by default (512 MiB, configurable per instance).
pub const DEFAULT_FRAME_CACHE_BYTES: usize = 512 * 1024 * 1024;
/// Decoded audio larger than this is kept in a memory-mapped temp file instead
/// of RAM (configurable per instance).
pub const AUDIO_RAM_LIMIT_BYTES: usize = 256 * 1024 * 1024;

const GET_AUDIO_CHUNK_FRAMES: i64 = 1 << 20;

/// Progress of the ongoing indexing (bytes read / total bytes), to display a percentage.
static INDEX_CURRENT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static INDEX_TOTAL: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Percentage (0–100) of the ongoing indexing, or `None` if none is being measured.
pub fn indexing_percent() -> Option<u8> {
    let total = INDEX_TOTAL.load(Ordering::Relaxed);
    if total <= 0 {
        return None;
    }
    let current = INDEX_CURRENT.load(Ordering::Relaxed).clamp(0, total);
    Some((current as f64 * 100.0 / total as f64).round() as u8)
}

fn reset_indexing_progress() {
    INDEX_CURRENT.store(0, Ordering::Relaxed);
    INDEX_TOTAL.store(0, Ordering::Relaxed);
}

unsafe extern "C" fn indexing_progress(current: i64, total: i64, private: *mut c_void) -> i32 {
    INDEX_CURRENT.store(current, Ordering::Relaxed);
    INDEX_TOTAL.store(total, Ordering::Relaxed);
    if private.is_null() {
        return 0;
    }
    let flag = unsafe { &*(private as *const AtomicBool) };
    if flag.load(Ordering::Relaxed) {
        1
    } else {
        0
    }
}

struct OwnedIndex {
    api: Arc<FfmsApi>,
    ptr: *mut FFMS_Index,
}
impl Drop for OwnedIndex {
    fn drop(&mut self) {
        unsafe { (self.api.destroy_index)(self.ptr) }
    }
}

struct OwnedVideoSource {
    api: Arc<FfmsApi>,
    ptr: *mut FFMS_VideoSource,
}
impl Drop for OwnedVideoSource {
    fn drop(&mut self) {
        unsafe { (self.api.destroy_video_source)(self.ptr) }
    }
}

struct OwnedAudioSource {
    api: Arc<FfmsApi>,
    ptr: *mut FFMS_AudioSource,
}
impl Drop for OwnedAudioSource {
    fn drop(&mut self) {
        unsafe { (self.api.destroy_audio_source)(self.ptr) }
    }
}

struct IndexerHandle {
    api: Arc<FfmsApi>,
    ptr: *mut FFMS_Indexer,
}
impl Drop for IndexerHandle {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.api.cancel_indexing)(self.ptr) }
        }
    }
}

/// Concrete `MediaService` implemented on FFMS2.
pub struct FfmsMediaService {
    api: Arc<FfmsApi>,
    path: PathBuf,
    path_c: CString,
    index: Option<OwnedIndex>,
    video: Option<OwnedVideoSource>,
    /// Index track of the video (-1 if the file has none): the decoder is reopened on it after a release.
    video_track: i32,
    /// `(matrix, range, pixel format)` declared by the file, applied to HDR output when the decoder is reopened.
    input_format: Option<(c_int, c_int, c_int)>,
    /// Encoded output dimensions of the decoder: the file's native ones, or those
    /// reduced by the preview (see `set_preview_max_width`). `pack_frame` and the flip
    /// and rotation work with these.
    encoded_w: usize,
    encoded_h: usize,
    /// Native encoded dimensions of the open file (without preview).
    native_w: usize,
    native_h: usize,
    /// Maximum preview width (0 = full size), also stored before opening.
    preview_max_width: u32,
    rotation: i32,
    flip: i32,
    frames: usize,
    timecodes: Vec<Time>,
    keyframes: Vec<usize>,
    cache: FrameCache,
    /// RAM budget for decoded audio; above it, the audio goes to a memory-mapped
    /// file on disk (see `pcm`).
    audio_ram_limit: usize,
    /// Color declared by the open video (see `open_impl`).
    color: ColorInfo,
    /// The decoder delivers `rgba64le` (HDR video) and the conversion to RGBA8 is done
    /// on the CPU. It is decided on open, so enabling or disabling tone mapping does not
    /// force FFMS2 to be reconfigured.
    rgb64_output: bool,
    /// Active HDR tone mapping.
    tone_map_enabled: bool,
    /// Source peak when the metadata does not declare it.
    tone_map_peak_nits: f32,
}

// FFMS2 sources are not thread safe individually, but the service only exposes
// `&mut self` access; moving the whole service between threads is safe because
// at most one thread can call into it at any time.
unsafe impl Send for FfmsMediaService {}

impl FfmsMediaService {
    /// Loads FFMS2 from the default locations (see `discover_dll`).
    pub fn new() -> Result<Self> {
        let dll = discover_dll().ok_or_else(|| {
            error(t!(
                "ffms2.dll no encontrado: defina SEARSUB_FFMS2_DLL o coloque la biblioteca junto al ejecutable"
            ))
        })?;
        Self::with_dll(&dll)
    }

    /// Loads FFMS2 from an explicit DLL path.
    pub fn with_dll(dll: &Path) -> Result<Self> {
        let api = Arc::new(FfmsApi::load(dll)?);
        Ok(Self {
            api,
            path: PathBuf::new(),
            path_c: CString::default(),
            index: None,
            video: None,
            video_track: -1,
            input_format: None,
            encoded_w: 0,
            encoded_h: 0,
            native_w: 0,
            native_h: 0,
            preview_max_width: 0,
            rotation: 0,
            flip: 0,
            frames: 0,
            timecodes: Vec::new(),
            keyframes: Vec::new(),
            cache: FrameCache::new(DEFAULT_FRAME_CACHE_BYTES),
            audio_ram_limit: AUDIO_RAM_LIMIT_BYTES,
            color: ColorInfo::default(),
            rgb64_output: false,
            tone_map_enabled: true,
            tone_map_peak_nits: hdr::DEFAULT_PEAK_NITS,
        })
    }

    /// Enables or disables HDR video tone mapping (BT.2390 curve down to the SDR white
    /// of 203 nits). `peak_nits` is the source peak when the metadata does not
    /// declare it (default 1000); if the metadata has one, the metadata wins.
    /// It is enabled by default. With HDR disabled, the codes are shown without the curve.
    pub fn set_tone_mapping(&mut self, enabled: bool, peak_nits: f32) {
        self.tone_map_enabled = enabled;
        self.tone_map_peak_nits = if peak_nits.is_finite() && peak_nits > 0.0 {
            peak_nits
        } else {
            hdr::DEFAULT_PEAK_NITS
        };
        self.cache.clear();
    }

    /// Tone mapping state: (enabled, default source peak).
    pub fn tone_mapping(&self) -> (bool, f32) {
        (self.tone_map_enabled, self.tone_map_peak_nits)
    }

    /// Scaled preview: when `max_width` is smaller than the encoded width, frames are
    /// delivered scaled down to that width (even, keeping the original aspect ratio and an even height).
    /// 0 = full size, and a value equal to or greater than the width does not scale. FFMS2 scales and
    /// converts in the same pass (swscale), so the cost of conversion, copy and upload
    /// drops with the area. `MediaInfo` keeps the full logical dimensions; only those of the
    /// `VideoFrame` change. Changing it empties the frame cache. If FFMS2 rejects the size,
    /// the previous configuration is kept.
    pub fn set_preview_max_width(&mut self, max_width: u32) {
        let previous = self.preview_max_width;
        self.preview_max_width = max_width;
        let Some(ptr) = self.video.as_ref().map(|video| video.ptr) else {
            return; // applied on open
        };
        let (w, h) = preview_size(self.native_w as u32, self.native_h as u32, max_width);
        let (w, h) = (w as usize, h as usize);
        if (w, h) == (self.encoded_w, self.encoded_h) {
            return;
        }
        let rgb64 = self.rgb64_output;
        match configure_output(&self.api, ptr, rgb64, w, h) {
            Ok(()) => {
                self.encoded_w = w;
                self.encoded_h = h;
                self.cache.clear();
            }
            Err(failure) => {
                // It tries to go back to the previous output in case FFMS2 changed halfway.
                let (old_w, old_h) = (self.encoded_w, self.encoded_h);
                let _ = configure_output(&self.api, ptr, rgb64, old_w, old_h);
                self.preview_max_width = previous;
                eprintln!("{max_width} px preview not applied: {failure}");
            }
        }
    }

    /// Frees the video decoder and the cached frames, keeping the index, the timecodes and the audio. The decoder is
    /// opened again by the next `frame` call. Used while the picture comes from another decoder (the direct player).
    pub fn release_video_decoder(&mut self) {
        if self.video.take().is_some() {
            self.cache.clear();
        }
    }

    /// `true` while the video decoder is open (diagnostics and tests).
    pub fn video_decoder_open(&self) -> bool {
        self.video.is_some()
    }

    /// Configures the frame cache budget in bytes (RAM).
    pub fn set_frame_cache_bytes(&mut self, bytes: usize) {
        self.cache.set_budget(bytes);
    }

    /// Configures the RAM budget for decoded audio in bytes; larger tracks are
    /// decoded into a memory-mapped temp file (see `pcm`).
    pub fn set_audio_ram_limit(&mut self, bytes: usize) {
        self.audio_ram_limit = bytes;
    }

    /// RAM budget for decoded audio (diagnostics and tests).
    pub fn audio_ram_limit(&self) -> usize {
        self.audio_ram_limit
    }

    /// Cached frame count and bytes (diagnostics and tests).
    pub fn frame_cache_stats(&self) -> (usize, usize) {
        self.cache.stats()
    }

    fn index_has_frames(api: &FfmsApi, index: *mut FFMS_Index) -> bool {
        let mut err = FfmsErrorInfo::new();
        unsafe {
            let video = (api.get_first_indexed_track_of_type)(
                index,
                ffi::FFMS_TYPE_VIDEO,
                err.as_mut_ptr(),
            );
            if video >= 0 {
                let track = (api.get_track_from_index)(index, video);
                if !track.is_null() && (api.get_num_frames)(track) > 0 {
                    return true;
                }
            }
            let audio = (api.get_first_indexed_track_of_type)(
                index,
                ffi::FFMS_TYPE_AUDIO,
                err.as_mut_ptr(),
            );
            if audio >= 0 {
                let track = (api.get_track_from_index)(index, audio);
                if !track.is_null() && (api.get_num_frames)(track) > 0 {
                    return true;
                }
            }
        }
        false
    }

}

fn path_to_utf8(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| error(format!("Ruta no convertible a UTF-8: {}", path.display())))
}

fn normalize_path(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)
        .map_err(|e| error(format!("Ruta no válida '{}': {e}", path.display())))?;
    let canonical = std::fs::canonicalize(&absolute)
        .map_err(|e| error(format!("No se pudo abrir '{}': {e}", path.display())))?;
    Ok(strip_verbatim_prefix(canonical))
}

#[cfg(windows)]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest.to_string());
    }
    path
}

#[cfg(not(windows))]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

struct FileIdentity {
    size: u64,
    mtime_nanos: u128,
}

fn file_identity(path: &Path) -> Result<FileIdentity> {
    let metadata = std::fs::metadata(path)?;
    let mtime_nanos = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    Ok(FileIdentity {
        size: metadata.len(),
        mtime_nanos,
    })
}

/// Index file name from file identity (path + size + modification). Same
/// ingredients as the `ffms2cache` naming, with blake3 for the path.
fn index_file_name(path: &str, identity: &FileIdentity) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(path.as_bytes());
    hasher.update(b"\0");
    hasher.update(&identity.size.to_le_bytes());
    hasher.update(b"\0");
    hasher.update(identity.mtime_nanos.to_string().as_bytes());
    let digest = hasher.finalize().to_hex();
    format!(
        "{}_{}_{}.ffindex",
        &digest.as_str()[..16],
        identity.size,
        identity.mtime_nanos
    )
}

/// `FrameInfo.PTS * TimeBase.Num / TimeBase.Den` in microseconds, saturating.
/// Some tools store milliseconds (`PTS * Num / Den`); this keeps the full
/// microsecond precision of the same time base.
fn pts_to_micros(pts: i64, time_base: &FFMS_TrackTimeBase) -> i64 {
    if time_base.den == 0 {
        return 0;
    }
    let micros = (pts as i128) * (time_base.num as i128) * 1000 / (time_base.den as i128);
    micros.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// Output dimensions after applying rotation, mirroring
/// `GetWidth`/`GetHeight`.
fn output_dimensions(encoded_w: i32, encoded_h: i32, rotation: i32) -> (u32, u32) {
    let quarter = rotation % 180 == 90 || rotation % 180 == -90;
    let (w, h) = if quarter {
        (encoded_h, encoded_w)
    } else {
        (encoded_w, encoded_h)
    };
    (w.max(0) as u32, h.max(0) as u32)
}

/// Copies the rows of an FFMS2 frame (with its `stride`) into a block without padding.
/// `bytes_per_pixel` is 4 for RGBA8 and 8 for `rgba64le`.
fn pack_frame(
    frame: &FFMS_Frame,
    encoded_w: usize,
    encoded_h: usize,
    bytes_per_pixel: usize,
) -> Result<Vec<u8>> {
    let stride = frame.linesize[0];
    let source = frame.data[0];
    if source.is_null() || stride <= 0 {
        return Err(error(t!("FFMS2 entregó un fotograma sin datos utilizables")));
    }
    let stride = stride as usize;
    let row = encoded_w * bytes_per_pixel;
    if stride < row {
        return Err(error(t!("Stride del fotograma menor que el ancho")));
    }
    let mut packed = vec![0u8; row * encoded_h];
    unsafe {
        for y in 0..encoded_h {
            std::ptr::copy_nonoverlapping(
                source.add(y * stride),
                packed.as_mut_ptr().add(y * row),
                row,
            );
        }
    }
    Ok(packed)
}

/// FFmpeg pixel formats with more than 8 bits per channel (the rest are treated as 8).
const HIGH_DEPTH_PIX_FMTS: &[(&str, u8)] = &[
    ("yuv420p10le", 10),
    ("yuv422p10le", 10),
    ("yuv444p10le", 10),
    ("p010le", 10),
    ("p210le", 10),
    ("p410le", 10),
    ("gbrp10le", 10),
    ("yuv420p12le", 12),
    ("yuv422p12le", 12),
    ("yuv444p12le", 12),
    ("p012le", 12),
    ("gbrp12le", 12),
    ("yuv420p16le", 16),
    ("yuv422p16le", 16),
    ("yuv444p16le", 16),
    ("p016le", 16),
    ("gbrp16le", 16),
    ("rgb48le", 16),
    ("rgba64le", 16),
];

/// Bit depth of a pixel format. `lookup` resolves an FFmpeg name
/// to its identifier (-1 if it does not exist). An unlisted format counts as 8 bits.
fn bit_depth_for_pix_fmt(pix_fmt: c_int, lookup: impl Fn(&str) -> c_int) -> u8 {
    HIGH_DEPTH_PIX_FMTS
        .iter()
        .find(|(name, _)| {
            let id = lookup(name);
            id >= 0 && id == pix_fmt
        })
        .map_or(8, |(_, depth)| *depth)
}

/// Peak luminance of the HDR metadata, in nits: MaxCLL if it exists and is positive; otherwise
/// the maximum luminance of the mastering display.
fn peak_nits_from_metadata(content_light_max: Option<u32>, mastering_max: Option<f64>) -> Option<f32> {
    let nits = content_light_max
        .filter(|value| *value > 0)
        .map(f64::from)
        .or(mastering_max.filter(|value| value.is_finite() && *value > 0.0))?;
    Some(nits as f32)
}

/// Color declared by the first frame. FFMS2 delivers it per frame; the
/// pixel format is used for the bit depth.
fn stream_color(api: &FfmsApi, frame: &FFMS_Frame) -> ColorInfo {
    let code = |value: c_int| value.clamp(0, 255) as u8;
    let transfer = code(frame.transfer_characteristics);
    ColorInfo {
        matrix: if frame.color_space > 0 { code(frame.color_space) } else { UNSPECIFIED },
        primaries: if frame.color_primaries > 0 { code(frame.color_primaries) } else { UNSPECIFIED },
        transfer: if transfer > 0 { transfer } else { UNSPECIFIED },
        full_range: frame.color_range == ffi::FFMS_CR_JPEG,
        bit_depth: bit_depth_for_pix_fmt(frame.encoded_pixel_format, |name| pix_fmt_id(api, name)),
        hdr: hdr::hdr_kind_from_transfer(transfer),
        peak_nits: peak_nits_from_metadata(
            (frame.has_content_light_level != 0).then_some(frame.content_light_level_max),
            (frame.has_mastering_display_luminance != 0)
                .then_some(frame.mastering_display_max_luminance),
        ),
    }
}

/// FFmpeg identifier of a pixel format name (-1 if it does not exist).
fn pix_fmt_id(api: &FfmsApi, name: &str) -> c_int {
    match CString::new(name) {
        Ok(c_name) => unsafe { (api.get_pix_fmt)(c_name.as_ptr()) },
        Err(_) => -1,
    }
}

/// RGBA rows of an FFMS2 frame without copying them: `height` rows of `width` pixels
/// (`bytes_per_pixel` bytes each) separated by `stride` bytes. Returns the bytes covering
/// those rows and the `stride`. Valid until the next call to `get_frame`, which is when
/// it is consumed.
fn frame_rows(
    frame: &FFMS_Frame,
    width: usize,
    height: usize,
    bytes_per_pixel: usize,
) -> Result<(&[u8], usize)> {
    let stride = frame.linesize[0];
    let source = frame.data[0];
    if source.is_null() || stride <= 0 {
        return Err(error(t!("FFMS2 entregó un fotograma sin datos utilizables")));
    }
    let stride = stride as usize;
    let row = width * bytes_per_pixel;
    if stride < row {
        return Err(error(t!("Stride del fotograma menor que el ancho")));
    }
    if height == 0 {
        return Ok((&[], stride));
    }
    // The last row only needs its `row` valid bytes.
    let len = (height - 1) * stride + row;
    // SAFETY: FFMS2 delivers `height` rows of `stride` bytes, and the buffer stays alive until the
    // next call to `get_frame`, which does not happen before it is consumed here.
    Ok((unsafe { std::slice::from_raw_parts(source, len) }, stride))
}

/// Flip (positive = horizontal, negative = vertical) and rotation in a single pass: reads
/// `src` (RGBA, rows of `stride` bytes) and writes the result to a new `Arc<[u8]>`, without
/// intermediate buffers. Equivalent to applying the flip first and then the rotation, which is
/// what `flip_and_rotate_reference` did. Returns (pixels, width, height).
fn flip_and_rotate(
    src: &[u8],
    stride: usize,
    width: usize,
    height: usize,
    rotation: i32,
    flip: i32,
) -> (Arc<[u8]>, usize, usize) {
    let normalized = rotation.rem_euclid(360);
    let quarter = normalized == 90 || normalized == 270;
    let (out_w, out_h) = if quarter { (height, width) } else { (width, height) };
    let mut out: Arc<[MaybeUninit<u8>]> = Arc::new_uninit_slice(out_w * out_h * 4);
    let dst = Arc::get_mut(&mut out).expect("Arc recién creado es único");

    if quarter {
        // 90 and 270: each output pixel reads one column of the input (transposition). It is traversed
        // in blocks so that the input rows being read stay in cache.
        const TILE: usize = 32;
        for y0 in (0..out_h).step_by(TILE) {
            for x0 in (0..out_w).step_by(TILE) {
                for oy in y0..(y0 + TILE).min(out_h) {
                    for ox in x0..(x0 + TILE).min(out_w) {
                        let (fc, fr) = if normalized == 90 {
                            (oy, height - 1 - ox)
                        } else {
                            (width - 1 - oy, ox)
                        };
                        let sr = if flip < 0 { height - 1 - fr } else { fr };
                        let sc = if flip > 0 { width - 1 - fc } else { fc };
                        let from = sr * stride + sc * 4;
                        let to = (oy * out_w + ox) * 4;
                        for (d, s) in dst[to..to + 4].iter_mut().zip(&src[from..from + 4]) {
                            d.write(*s);
                        }
                    }
                }
            }
        }
    } else {
        // 0 and 180: each output row comes from one input row, with the columns in
        // forward or reversed order.
        let reversed = (normalized == 180) != (flip > 0);
        for oy in 0..out_h {
            let fr = if normalized == 180 { height - 1 - oy } else { oy };
            let sr = if flip < 0 { height - 1 - fr } else { fr };
            let row = &src[sr * stride..sr * stride + width * 4];
            let target = &mut dst[oy * width * 4..(oy + 1) * width * 4];
            if reversed {
                for (out_px, in_px) in target.chunks_exact_mut(4).zip(row.chunks_exact(4).rev()) {
                    for (d, s) in out_px.iter_mut().zip(in_px) {
                        d.write(*s);
                    }
                }
            } else {
                for (d, s) in target.iter_mut().zip(row) {
                    d.write(*s);
                }
            }
        }
    }
    // SAFETY: each output position is written exactly once: the mapping between output
    // and input pixels is bijective in both branches.
    (unsafe { out.assume_init() }, out_w, out_h)
}

impl MediaService for FfmsMediaService {
    fn open(&mut self, path: &Path, cache: &Path, cancel: &Cancellation) -> Result<MediaInfo> {
        open_impl(self, path, cache, cancel)
    }

    fn frame(&mut self, number: usize) -> Result<VideoFrame> {
        frame_impl(self, number)
    }

    fn audio(&mut self, track: i32, rate: u32, cancel: &Cancellation) -> Result<AudioBuffer> {
        audio_impl(self, track, rate, cancel)
    }

    fn set_tone_mapping(&mut self, enabled: bool, peak_nits: f32) {
        FfmsMediaService::set_tone_mapping(self, enabled, peak_nits);
    }

    fn set_preview_max_width(&mut self, max_width: u32) {
        FfmsMediaService::set_preview_max_width(self, max_width);
    }

    fn release_video_decoder(&mut self) {
        FfmsMediaService::release_video_decoder(self);
    }
}

/// Opens the video decoder again if it was released (see [`FfmsMediaService::release_video_decoder`]), with the same
/// output configuration it had.
fn ensure_video_source(service: &mut FfmsMediaService) -> Result<()> {
    if service.video.is_some() || service.video_track < 0 {
        return Ok(());
    }
    let index = service.index.as_ref().ok_or_else(|| error("No hay archivo abierto"))?;
    let mut err = FfmsErrorInfo::new();
    let source = unsafe {
        (service.api.create_video_source)(
            service.path_c.as_ptr(),
            service.video_track,
            index.ptr,
            0,
            ffi::FFMS_SEEK_NORMAL,
            err.as_mut_ptr(),
        )
    };
    if source.is_null() {
        return Err(err.to_error("No se pudo reabrir el vídeo"));
    }
    let video = OwnedVideoSource { api: Arc::clone(&service.api), ptr: source };
    if let (true, Some(set_input_format), Some((matrix, range, format))) =
        (service.rgb64_output, service.api.set_input_format_v, service.input_format)
    {
        // Same best effort as on open: the matrix declared by the file for the HDR conversion.
        unsafe { set_input_format(video.ptr, matrix, range, format, err.as_mut_ptr()) };
    }
    let (w, h) = preview_size(service.native_w as u32, service.native_h as u32, service.preview_max_width);
    let (w, h) = (w as usize, h as usize);
    configure_output(&service.api, video.ptr, service.rgb64_output, w, h)?;
    service.encoded_w = w;
    service.encoded_h = h;
    service.video = Some(video);
    Ok(())
}

/// Sets FFMS2's output for `video`: RGBA8 (or `rgba64le` with HDR) of `width`x`height`
/// encoded pixels. With dimensions different from the native ones, FFMS2 rescales with swscale
/// (bilinear) while converting.
fn configure_output(
    api: &FfmsApi,
    video: *mut FFMS_VideoSource,
    rgb64: bool,
    width: usize,
    height: usize,
) -> Result<()> {
    let format_name = if rgb64 { c"rgba64le" } else { c"rgba" };
    let target = unsafe { (api.get_pix_fmt)(format_name.as_ptr()) };
    if target < 0 {
        return Err(error(format!(
            "FFMS2 no reconoce el formato {}",
            format_name.to_string_lossy()
        )));
    }
    let formats = [target, -1];
    let mut err = FfmsErrorInfo::new();
    let result = unsafe {
        (api.set_output_format_v2)(
            video,
            formats.as_ptr(),
            width as c_int,
            height as c_int,
            ffi::FFMS_RESIZER_BILINEAR,
            err.as_mut_ptr(),
        )
    };
    if result != 0 {
        return Err(err.to_error("No se pudo configurar la salida del vídeo"));
    }
    Ok(())
}

fn open_impl(
    service: &mut FfmsMediaService,
    path: &Path,
    cache_dir: &Path,
    cancel: &Cancellation,
) -> Result<MediaInfo> {
    cancel.check()?;

    // Reset previous state: opening a new file invalidates the old one.
    service.video = None;
    service.video_track = -1;
    service.input_format = None;
    service.index = None;
    service.frames = 0;
    service.timecodes.clear();
    service.keyframes.clear();
    service.cache.clear();
    service.encoded_w = 0;
    service.encoded_h = 0;
    service.native_w = 0;
    service.native_h = 0;
    service.rotation = 0;
    service.flip = 0;
    service.color = ColorInfo::default();
    service.rgb64_output = false;

    let normalized = normalize_path(path)?;
    let path_text = path_to_utf8(&normalized)?;
    service.path = normalized.clone();
    service.path_c =
        CString::new(path_text.clone()).map_err(|_| error("Ruta con caracteres no válidos"))?;

    let identity = file_identity(&normalized)?;
    let index_dir = cache_dir.join("ffms2");
    std::fs::create_dir_all(&index_dir)?;
    let index_path = index_dir.join(index_file_name(&path_text, &identity));

    let mut err = FfmsErrorInfo::new();

    // The indexer both indexes the file and enumerates tracks with codec names,
    // which the index API alone cannot provide.
    let mut indexer = unsafe {
        let ptr = (service.api.create_indexer)(service.path_c.as_ptr(), err.as_mut_ptr());
        if ptr.is_null() {
            return Err(err.to_error(&format!("No se pudo abrir '{}'", path.display())));
        }
        IndexerHandle {
            api: Arc::clone(&service.api),
            ptr,
        }
    };

    let mut audio_tracks: Vec<TrackInfo> = Vec::new();
    {
        let track_count = unsafe { (service.api.get_num_tracks_i)(indexer.ptr) };
        for track in 0..track_count {
            let track_type = unsafe { (service.api.get_track_type_i)(indexer.ptr, track) };
            if track_type == ffi::FFMS_TYPE_AUDIO {
                let name_ptr = unsafe { (service.api.get_codec_name_i)(indexer.ptr, track) };
                let codec = if name_ptr.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(name_ptr) }
                        .to_string_lossy()
                        .into_owned()
                };
                let label = if codec.is_empty() {
                    format!("Pista {track}")
                } else {
                    format!("Pista {track} ({codec})")
                };
                audio_tracks.push(TrackInfo {
                    index: track,
                    label,
                });
            }
        }
    }

    // Reuse a cached index when it belongs to this exact file content.
    let mut index: Option<OwnedIndex> = None;
    if index_path.is_file() {
        if let Ok(index_name) = CString::new(index_path.to_string_lossy().as_bytes()) {
            let candidate = unsafe { (service.api.read_index)(index_name.as_ptr(), err.as_mut_ptr()) };
            if !candidate.is_null() {
                let belongs = unsafe {
                    (service.api.index_belongs_to_file)(
                        candidate,
                        service.path_c.as_ptr(),
                        err.as_mut_ptr(),
                    )
                } == 0;
                if belongs && FfmsMediaService::index_has_frames(&service.api, candidate) {
                    index = Some(OwnedIndex {
                        api: Arc::clone(&service.api),
                        ptr: candidate,
                    });
                } else {
                    unsafe { (service.api.destroy_index)(candidate) };
                }
            }
        }
    }

    if index.is_none() {
        // Index video and audio tracks (the contract exposes every audio track).
        unsafe {
            (service.api.track_type_index_settings)(indexer.ptr, ffi::FFMS_TYPE_VIDEO, 1, 0);
            (service.api.track_type_index_settings)(indexer.ptr, ffi::FFMS_TYPE_AUDIO, 1, 0);
        }
        let flag = Arc::clone(&cancel.0);
        reset_indexing_progress();
        unsafe {
            (service.api.set_progress_callback)(
                indexer.ptr,
                indexing_progress,
                Arc::as_ptr(&flag) as *mut c_void,
            );
        }
        let built = unsafe {
            (service.api.do_indexing2)(indexer.ptr, ffi::FFMS_IEH_STOP_TRACK, err.as_mut_ptr())
        };
        reset_indexing_progress();
        // FFMS_DoIndexing2 always consumes the indexer, success or not.
        indexer.ptr = std::ptr::null_mut();
        drop(indexer);
        if built.is_null() {
            return Err(err.to_error("Indexado fallido"));
        }
        // Persist for later opens; failures only cost re-indexing.
        if let Ok(index_name) = CString::new(index_path.to_string_lossy().as_bytes()) {
            unsafe {
                (service.api.write_index)(index_name.as_ptr(), built, err.as_mut_ptr());
            }
        }
        index = Some(OwnedIndex {
            api: Arc::clone(&service.api),
            ptr: built,
        });
    } else {
        drop(indexer);
    }
    let index = index.expect("index available after caching or building");

    let video_track = unsafe {
        (service.api.get_first_indexed_track_of_type)(
            index.ptr,
            ffi::FFMS_TYPE_VIDEO,
            err.as_mut_ptr(),
        )
    };
    let has_video = video_track >= 0;
    if !has_video && audio_tracks.is_empty() {
        return Err(error(format!(
            "'{}' no contiene pistas de vídeo ni audio utilizables",
            path.display()
        )));
    }

    let mut width = 0u32;
    let mut height = 0u32;
    let mut frames = 0usize;
    let mut timecodes: Vec<Time> = Vec::new();
    let mut keyframes: Vec<usize> = Vec::new();
    let duration;

    if has_video {
        let source_ptr = unsafe {
            (service.api.create_video_source)(
                service.path_c.as_ptr(),
                video_track,
                index.ptr,
                0,
                ffi::FFMS_SEEK_NORMAL,
                err.as_mut_ptr(),
            )
        };
        if source_ptr.is_null() {
            return Err(err.to_error(&format!("No se pudo abrir el vídeo de '{}'", path.display())));
        }
        let video = OwnedVideoSource {
            api: Arc::clone(&service.api),
            ptr: source_ptr,
        };

        let properties = unsafe { (service.api.get_video_properties)(video.ptr) };
        if properties.is_null() {
            return Err(error("FFMS2 no entregó propiedades de vídeo"));
        }
        let properties = unsafe { &*properties };
        if properties.num_frames <= 0 {
            return Err(error("El vídeo no contiene fotogramas"));
        }

        let first = unsafe { (service.api.get_frame)(video.ptr, 0, err.as_mut_ptr()) };
        if first.is_null() {
            return Err(err.to_error("No se pudo decodificar el primer fotograma"));
        }
        let first = unsafe { &*first };
        if first.encoded_width <= 0 || first.encoded_height <= 0 {
            return Err(error("Dimensiones de vídeo inválidas"));
        }
        let encoded_width = first.encoded_width;
        let encoded_height = first.encoded_height;
        service.native_w = encoded_width as usize;
        service.native_h = encoded_height as usize;
        // Decoder output: the preview (if any) reduces the encoded size; the
        // logical dimensions of `MediaInfo` remain the native ones.
        let (out_w, out_h) = preview_size(
            encoded_width as u32,
            encoded_height as u32,
            service.preview_max_width,
        );
        service.encoded_w = out_w as usize;
        service.encoded_h = out_h as usize;
        service.rotation = properties.rotation;
        service.flip = properties.flip;
        (width, height) = output_dimensions(encoded_width, encoded_height, properties.rotation);

        // Color before changing the output: `first` stops being valid after touching the source.
        let color = stream_color(&service.api, first);
        let input_matrix = first.color_space;
        let input_range = first.color_range;
        let input_format = first.encoded_pixel_format;
        service.color = color;
        service.video_track = video_track;
        service.input_format = Some((input_matrix, input_range, input_format));
        // HDR is decoded at 16 bits per channel to apply the curve on the CPU; the rest stays in RGBA8.
        service.rgb64_output = color.hdr != HdrKind::None;
        if service.rgb64_output && color.matrix != UNSPECIFIED {
            if let Some(set_input_format) = service.api.set_input_format_v {
                // Best effort: sets the YUV→RGB matrix declared by the file. If FFMS2
                // rejects it, the conversion keeps its default value.
                unsafe {
                    set_input_format(
                        video.ptr,
                        input_matrix,
                        input_range,
                        input_format,
                        err.as_mut_ptr(),
                    )
                };
            }
        }

        // Packed output for the contract's VideoFrame: RGBA8, or rgba64le for HDR; scaled when a
        // preview width is set.
        configure_output(
            &service.api,
            video.ptr,
            service.rgb64_output,
            service.encoded_w,
            service.encoded_h,
        )?;

        // Timecodes from real PTS (VFR safe) plus keyframe list.
        let track = unsafe { (service.api.get_track_from_video)(video.ptr) };
        if track.is_null() {
            return Err(error("FFMS2 no entregó la pista de vídeo"));
        }
        let time_base = unsafe { (service.api.get_time_base)(track) };
        if time_base.is_null() {
            return Err(error("FFMS2 no entregó la base de tiempos"));
        }
        let time_base = unsafe { &*time_base };
        timecodes.reserve(properties.num_frames as usize);
        for number in 0..properties.num_frames {
            let info = unsafe { (service.api.get_frame_info)(track, number) };
            if info.is_null() {
                return Err(error(format!(
                    "FFMS2 no entregó información del fotograma {number}"
                )));
            }
            let info: &FFMS_FrameInfo = unsafe { &*info };
            if info.key_frame != 0 {
                keyframes.push(number as usize);
            }
            timecodes.push(Time(pts_to_micros(info.pts, time_base)));
        }
        frames = properties.num_frames as usize;
        let content_seconds = (properties.last_end_time - properties.first_time).max(0.0);
        duration = Time((content_seconds * 1_000_000.0).round() as i64);
        service.video = Some(video);
    } else {
        duration = match measure_audio_duration(
            &service.api,
            &service.path_c,
            index.ptr,
            audio_tracks[0].index,
        ) {
            Ok(value) => value,
            Err(err) => return Err(err),
        };
    }

    service.index = Some(index);
    service.frames = frames;
    service.timecodes = timecodes;
    service.keyframes = keyframes;

    let info = MediaInfo {
        path: path.to_path_buf(),
        width,
        height,
        frames,
        timecodes: service.timecodes.clone(),
        keyframes: service.keyframes.clone(),
        audio_tracks: audio_tracks.clone(),
        duration,
        color: service.color,
    };
    cancel.check()?;
    Ok(info)
}

fn measure_audio_duration(
    api: &FfmsApi,
    path_c: &CString,
    index: *mut FFMS_Index,
    track: i32,
) -> Result<Time> {
    let mut err = FfmsErrorInfo::new();
    let source = unsafe {
        (api.create_audio_source)(
            path_c.as_ptr(),
            track,
            index,
            ffi::FFMS_DELAY_FIRST_VIDEO_TRACK,
            err.as_mut_ptr(),
        )
    };
    if source.is_null() {
        return Err(err.to_error("No se pudo abrir la pista de audio"));
    }
    let properties = unsafe { (api.get_audio_properties)(source) };
    let result = if properties.is_null() {
        Err(error("FFMS2 no entregó propiedades de audio"))
    } else {
        let properties = unsafe { &*properties };
        if properties.sample_rate <= 0 || properties.num_samples <= 0 {
            Err(error("Pista de audio sin muestras utilizables"))
        } else {
            Ok(Time(
                ((properties.num_samples as f64 / properties.sample_rate as f64) * 1_000_000.0)
                    .round() as i64,
            ))
        }
    };
    unsafe { (api.destroy_audio_source)(source) };
    result
}

fn frame_impl(service: &mut FfmsMediaService, number: usize) -> Result<VideoFrame> {
    {
        if service.video.is_none() && service.video_track < 0 {
            return Err(error("No hay vídeo abierto"));
        }
        if number >= service.frames {
            return Err(error(format!(
                "Fotograma {number} fuera de rango (0..{})",
                service.frames
            )));
        }
        if let Some(cached) = service.cache.get(number) {
            return Ok(cached);
        }
        // The decoder may have been released while another one served the picture: it comes back on demand.
        ensure_video_source(service)?;
        let video = service
            .video
            .as_ref()
            .ok_or_else(|| error("No hay vídeo abierto"))?;
        let mut err = FfmsErrorInfo::new();
        let raw = unsafe { (service.api.get_frame)(video.ptr, number as i32, err.as_mut_ptr()) };
        if raw.is_null() {
            return Err(err.to_error(&format!("No se pudo decodificar el fotograma {number}")));
        }
        let raw = unsafe { &*raw };
        let (w, h) = (service.encoded_w, service.encoded_h);
        // Rows are read with the configured output dimensions: the frame must have those.
        if raw.scaled_width as usize != w || raw.scaled_height as usize != h {
            return Err(error(format!(
                "FFMS2 entregó {}x{} y la salida configurada es {w}x{h}",
                raw.scaled_width, raw.scaled_height
            )));
        }
        // SDR: the flip and rotation read the rows of FFMS2's buffer and write the result
        // only once. HDR: the rgba64 -> RGBA8 sRGB conversion runs before the flip and the rotation.
        let (data, out_w, out_h) = if service.rgb64_output {
            let packed = pack_frame(raw, w, h, 8)?;
            let conversion = if service.tone_map_enabled {
                Conversion::ToneMap {
                    kind: service.color.hdr,
                    source_peak_nits: service
                        .color
                        .peak_nits
                        .unwrap_or(service.tone_map_peak_nits),
                }
            } else {
                Conversion::Plain
            };
            let rgba = hdr::rgb64_to_rgba8(&packed, w, h, conversion)?;
            flip_and_rotate(&rgba, w * 4, w, h, service.rotation, service.flip)
        } else {
            let (rows, stride) = frame_rows(raw, w, h, 4)?;
            flip_and_rotate(rows, stride, w, h, service.rotation, service.flip)
        };
        let pts = service.timecodes.get(number).copied().unwrap_or_default();
        let frame = VideoFrame {
            number,
            pts,
            width: out_w as u32,
            height: out_h as u32,
            stride: out_w * 4,
            rgba: data,
        };
        service.cache.insert(number, frame.clone());
        Ok(frame)
    }
}

fn audio_impl(
    service: &mut FfmsMediaService,
    track: i32,
    rate: u32,
    cancel: &Cancellation,
) -> Result<AudioBuffer> {
    cancel.check()?;
    if rate == 0 {
        return Err(error("Frecuencia de muestreo solicitada inválida"));
    }
    if track < 0 {
        return Err(error("Pista de audio inválida"));
    }
    let index = service
        .index
        .as_ref()
        .ok_or_else(|| error("No hay archivo abierto"))?;

    let index_track = unsafe { (service.api.get_track_from_index)(index.ptr, track) };
    if index_track.is_null()
        || unsafe { (service.api.get_track_type)(index_track) } != ffi::FFMS_TYPE_AUDIO
    {
        return Err(error(format!("La pista {track} no es una pista de audio")));
    }

    let mut err = FfmsErrorInfo::new();
    let source = unsafe {
        (service.api.create_audio_source)(
            service.path_c.as_ptr(),
            track,
            index.ptr,
            ffi::FFMS_DELAY_FIRST_VIDEO_TRACK,
            err.as_mut_ptr(),
        )
    };
    if source.is_null() {
        return Err(err.to_error(&format!("No se pudo abrir la pista de audio {track}")));
    }
    let source = OwnedAudioSource {
        api: Arc::clone(&service.api),
        ptr: source,
    };

    let properties = unsafe { (service.api.get_audio_properties)(source.ptr) };
    if properties.is_null() {
        return Err(error("FFMS2 no entregó propiedades de audio"));
    }
    let properties = unsafe { &*properties };
    let source_rate = properties.sample_rate;
    let source_channels = properties.channels;
    let source_samples = properties.num_samples;
    if source_rate <= 0 || source_channels <= 0 || source_channels > 32 || source_samples <= 0 {
        return Err(error("Pista de audio sin muestras utilizables"));
    }

    // Storage decision: both the decoded track and, if resampling, the output
    // stay in RAM only while they fit the per-instance budget; larger tracks go
    // to a memory-mapped temp file (same `&[f32]` view for consumers).
    let limit = service.audio_ram_limit;

    // Interleaved f32 output; FFMS2 rejects rate changes, so the source rate is kept.
    let options = unsafe { (service.api.create_resample_options)(source.ptr) };
    if options.is_null() {
        return Err(error("FFMS2 no pudo preparar la conversión de audio"));
    }
    unsafe { (*options).sample_format = ffi::FFMS_FMT_FLT };
    let result = unsafe { (service.api.set_output_format_a)(source.ptr, options, err.as_mut_ptr()) };
    unsafe { (service.api.destroy_resample_options)(options) };
    if result != 0 {
        return Err(err.to_error("FFMS2 no pudo convertir el audio a f32"));
    }

    let properties = unsafe { (service.api.get_audio_properties)(source.ptr) };
    if properties.is_null() {
        return Err(error("FFMS2 no entregó propiedades de audio"));
    }
    let properties = unsafe { &*properties };
    let channels = properties.channels as u16;
    let frames = properties.num_samples;
    if channels == 0 || frames <= 0 {
        return Err(error("Pista de audio sin muestras tras configurar la salida"));
    }

    let decoded_values = frames as usize * channels as usize;
    let decoded: AudioSamples = if decoded_values.saturating_mul(4) > limit {
        let source_ptr = source.ptr;
        AudioSamples::Stored(Arc::new(MappedPcm::build(decoded_values, |region| {
            decode_frames(service, source_ptr, frames, channels, region, cancel)
        })?))
    } else {
        let mut samples: Vec<f32> = Vec::new();
        samples
            .try_reserve_exact(decoded_values)
            .map_err(|_| error("No hay memoria para el audio decodificado"))?;
        samples.resize(decoded_values, 0.0);
        decode_frames(service, source.ptr, frames, channels, &mut samples, cancel)?;
        samples.into()
    };

    let samples = if rate != source_rate as u32 {
        let out_values = resampled_len(decoded.len(), channels, source_rate as u32, rate)?;
        if out_values.saturating_mul(4) > limit {
            let source_rate = source_rate as u32;
            AudioSamples::Stored(Arc::new(MappedPcm::build(out_values, |region| {
                resample_into(&decoded, channels, source_rate, rate, region)
            })?))
        } else {
            let mut out: Vec<f32> = Vec::new();
            out.try_reserve_exact(out_values)
                .map_err(|_| error("No hay memoria para el audio remuestreado"))?;
            out.resize(out_values, 0.0);
            resample_into(&decoded, channels, source_rate as u32, rate, &mut out)?;
            out.into()
        }
    } else {
        decoded
    };
    cancel.check()?;
    Ok(AudioBuffer {
        sample_rate: rate,
        channels,
        samples,
    })
}

/// Decodes `frames` interleaved frames of an FFMS2 audio source into `target`
/// (`frames * channels` samples), checking cancellation between chunks.
fn decode_frames(
    service: &FfmsMediaService,
    source: *mut FFMS_AudioSource,
    frames: i64,
    channels: u16,
    target: &mut [f32],
    cancel: &Cancellation,
) -> Result<()> {
    let channels = channels as usize;
    debug_assert_eq!(target.len(), frames as usize * channels, "destino de decodificación");
    let mut position = 0i64;
    let mut err = FfmsErrorInfo::new();
    while position < frames {
        cancel.check()?;
        let chunk = (frames - position).min(GET_AUDIO_CHUNK_FRAMES);
        let offset = position as usize * channels;
        let result = unsafe {
            (service.api.get_audio)(
                source,
                target.as_mut_ptr().add(offset).cast::<c_void>(),
                position,
                chunk,
                err.as_mut_ptr(),
            )
        };
        if result != 0 {
            return Err(err.to_error("Fallo al decodificar audio"));
        }
        position += chunk;
    }
    Ok(())
}


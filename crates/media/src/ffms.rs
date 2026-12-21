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
use crate::yuv;
use snapcue_contracts::{
    error, preview_size, t, AudioBuffer, AudioSamples, Cancellation, ColorInfo, HdrKind, MediaInfo,
    MediaService, Result, Time, TrackInfo, VideoFrame, UNSPECIFIED,
};
use std::ffi::{c_int, c_void, CStr, CString};
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Two UHD or eight HD pictures for paused seeking. Streaming uses its own pair of frames.
pub const DEFAULT_FRAME_CACHE_BYTES: usize = 64 * 1024 * 1024;

// Every frame thread retains additional reference frames. Limit the cost of high
// resolution sources on machines where FFmpeg would otherwise use all logical CPUs.
fn decoder_threads(codec: &[u8]) -> i32 {
    let cap = match codec {
        b"h264" | b"mpeg4" => 2,
        b"hevc" => 3,
        _ => 4,
    };
    std::thread::available_parallelism().map_or(2, |n| n.get().min(cap) as i32)
}
/// Decoded audio larger than this is kept in a memory-mapped temp file instead
/// of RAM (configurable per instance).
pub const AUDIO_RAM_LIMIT_BYTES: usize = 48 * 1024 * 1024;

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
    video_threads: i32,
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
    timecodes: Arc<[Time]>,
    reuse_timeline: bool,
    cache: FrameCache,
    cpu_output: CpuOutput,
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
                "ffms2.dll no encontrado: defina SNAPCUE_FFMS2_DLL o coloque la biblioteca junto al ejecutable"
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
            video_threads: decoder_threads(b""),
            input_format: None,
            encoded_w: 0,
            encoded_h: 0,
            native_w: 0,
            native_h: 0,
            preview_max_width: 0,
            rotation: 0,
            flip: 0,
            frames: 0,
            timecodes: Arc::default(),
            reuse_timeline: false,
            cache: FrameCache::new(DEFAULT_FRAME_CACHE_BYTES),
            cpu_output: CpuOutput::Probe,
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
        self.cpu_output = CpuOutput::Probe;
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
        self.cpu_output = CpuOutput::Probe;
        if self.video.take().is_some() {
            self.cache.clear();
        }
    }

    /// `true` while the video decoder is open (diagnostics and tests).
    pub fn video_decoder_open(&self) -> bool {
        self.video.is_some()
    }

    /// Release shared index metadata without invalidating any live timeline.
    pub fn clear_timeline_cache() {
        timeline::clear();
    }

    /// Let repeated opens defer CPU decoder creation until a picture is requested.
    /// The index is still validated by FFMS2 on each open.
    pub fn reuse_timeline(&mut self, enabled: bool) {
        self.reuse_timeline = enabled;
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

    /// Prepare only the index when the caller needs PCM from a known track.
    /// Retain video timestamps for FFMS2's original audio alignment policy.
    pub fn open_audio_index(&mut self, path: &Path, cache: &Path, cancel: &Cancellation) -> Result<()> {
        let file = read_file_index(self, path, cache, cancel, true)?;
        self.index = Some(file.index);
        Ok(())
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

/// Moves the timeline so that the first frame is at zero. Subtitle times count from the first picture of the video
/// (that is how scripts are timed), the audio is aligned to that same frame (`FFMS_DELAY_FIRST_VIDEO_TRACK`) and the
/// direct decoder counts from the stream start: a Matroska whose first frame is at 84 ms would otherwise put every
/// picture 2–3 frames away from its lines.
pub(crate) fn normalize_timecodes(timecodes: &mut [Time]) {
    if let Some(first) = timecodes.first().map(|t| t.0).filter(|first| *first != 0) {
        for time in timecodes.iter_mut() {
            time.0 -= first;
        }
    }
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
#[cfg(test)]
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

/// Two-pass reference (flip, then rotation) that `frame_impl` used before
/// `flip_and_rotate`. It is only kept to check that the result is byte-for-byte identical.
#[cfg(test)]
fn flip_and_rotate_reference(
    packed: Vec<u8>,
    encoded_w: usize,
    encoded_h: usize,
    rotation: i32,
    flip: i32,
) -> (Vec<u8>, usize, usize) {
    let row = encoded_w * 4;
    let mut current = packed;
    if flip != 0 {
        let mut out = vec![0u8; current.len()];
        for y in 0..encoded_h {
            let source_y = if flip < 0 { encoded_h - 1 - y } else { y };
            out[y * row..(y + 1) * row]
                .copy_from_slice(&current[source_y * row..(source_y + 1) * row]);
        }
        if flip > 0 {
            for y in 0..encoded_h {
                let line = &mut out[y * row..(y + 1) * row];
                for x in 0..encoded_w / 2 {
                    let left = x * 4;
                    let right = (encoded_w - 1 - x) * 4;
                    for channel in 0..4 {
                        line.swap(left + channel, right + channel);
                    }
                }
            }
        }
        current = out;
    }
    // FFMS2 reports the rotation in clockwise degrees to apply to the frame: an iPhone in portrait
    // stores 90 (equivalent to -270). 90 rotates clockwise and 270 (or -90) counterclockwise.
    let normalized = rotation.rem_euclid(360);
    if normalized == 180 {
        let mut out = vec![0u8; current.len()];
        for x in 0..encoded_h {
            for y in 0..encoded_w {
                let dst = 4 * (encoded_w * x + y);
                let src = row * (encoded_h - 1 - x) + 4 * (encoded_w - 1 - y);
                out[dst..dst + 4].copy_from_slice(&current[src..src + 4]);
            }
        }
        return (out, encoded_w, encoded_h);
    }
    if normalized == 90 {
        let mut out = vec![0u8; current.len()];
        for x in 0..encoded_w {
            for y in 0..encoded_h {
                let dst = 4 * (encoded_h * x + y);
                let src = row * (encoded_h - 1 - y) + 4 * x;
                out[dst..dst + 4].copy_from_slice(&current[src..src + 4]);
            }
        }
        return (out, encoded_h, encoded_w);
    }
    if normalized == 270 {
        let mut out = vec![0u8; current.len()];
        for x in 0..encoded_w {
            for y in 0..encoded_h {
                let dst = 4 * (encoded_h * x + y);
                let src = row * y + 4 * (encoded_w - 1 - x);
                out[dst..dst + 4].copy_from_slice(&current[src..src + 4]);
            }
        }
        return (out, encoded_h, encoded_w);
    }
    (current, encoded_w, encoded_h)
}

impl MediaService for FfmsMediaService {
    fn open(&mut self, path: &Path, cache: &Path, cancel: &Cancellation) -> Result<MediaInfo> {
        open_impl(self, path, cache, cancel)
    }

    fn frame(&mut self, number: usize) -> Result<VideoFrame> {
        frame_impl(self, number, FrameUse::Reference, None)
    }

    fn preview_frame(&mut self, number: usize) -> Result<VideoFrame> {
        frame_impl(self, number, FrameUse::Preview, None)
    }

    fn playback_frame(&mut self, number: usize, buffer: Option<Arc<[u8]>>) -> Result<VideoFrame> {
        frame_impl(self, number, FrameUse::Stream, buffer)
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
            service.video_threads,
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

mod timeline;

struct FileIndex {
    index_path: PathBuf,
    validated: bool,
    index: OwnedIndex,
    audio_tracks: Vec<TrackInfo>,
    video_threads: Vec<(i32,i32)>,
}

fn read_file_index(
    service: &mut FfmsMediaService,
    path: &Path,
    cache_dir: &Path,
    cancel: &Cancellation,
    audio_only: bool,
) -> Result<FileIndex> {
    cancel.check()?;

    // Reset previous state: opening a new file invalidates the old one.
    service.cpu_output = CpuOutput::Probe;
    service.video = None;
    service.video_track = -1;
    service.input_format = None;
    service.index = None;
    service.frames = 0;
    service.timecodes = Arc::default();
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

    // An audio worker already has a track number from the primary reader.
    // A validated cached index is sufficient for FFMS_CreateAudioSource.
    if audio_only && let Some(index) = index.take() {
        cancel.check()?;
        return Ok(FileIndex {index_path, validated:true, index, audio_tracks: vec![], video_threads: vec![]});
    }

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
    let mut video_threads = Vec::new();
    {
        let track_count = unsafe { (service.api.get_num_tracks_i)(indexer.ptr) };
        for track in 0..track_count {
            let track_type = unsafe { (service.api.get_track_type_i)(indexer.ptr, track) };
            if track_type == ffi::FFMS_TYPE_VIDEO {
                let name = unsafe { (service.api.get_codec_name_i)(indexer.ptr, track) };
                if !name.is_null() {
                    let codec = unsafe { CStr::from_ptr(name) }.to_bytes();
                    video_threads.push((track, decoder_threads(codec)));
                }
            } else if track_type == ffi::FFMS_TYPE_AUDIO {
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

    let validated = index.is_some();
    if !validated {
        timeline::invalidate(&index_path);
    }
    // Reuse a cached index when it belongs to this exact file content.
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
    cancel.check()?;
    Ok(FileIndex {
        index_path,
        validated,
        index: index.expect("index available after caching or building"),
        audio_tracks,
        video_threads,
    })
}

fn open_impl(
    service: &mut FfmsMediaService,
    path: &Path,
    cache_dir: &Path,
    cancel: &Cancellation,
) -> Result<MediaInfo> {
    let FileIndex { index, audio_tracks, video_threads, index_path, validated } = read_file_index(service,path,cache_dir,cancel,false)?;
    let mut err = FfmsErrorInfo::new();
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
        service.video_threads = video_threads.into_iter()
            .find_map(|(track, threads)| (track == video_track).then_some(threads))
            .unwrap_or_else(|| decoder_threads(b""));
        if service.reuse_timeline && validated
            && let Some(info) = timeline::restore(service, path, &index_path, video_track, &audio_tracks)
        {
            service.index = Some(index);
            cancel.check()?;
            return Ok(info);
        }
        let source_ptr = unsafe {
            (service.api.create_video_source)(
                service.path_c.as_ptr(),
                video_track,
                index.ptr,
                service.video_threads,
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
        normalize_timecodes(&mut timecodes);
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
    service.timecodes = timecodes.into();
    cancel.check()?;
    timeline::remember(service, index_path, &keyframes, duration);

    let info = MediaInfo {
        path: path.to_path_buf(),
        width,
        height,
        frames,
        timecodes: service.timecodes.to_vec(),
        keyframes,
        audio_tracks,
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

#[derive(Clone, Copy)]
enum CpuOutput {
    Probe,
    Packed,
    Native(yuv::Plan),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameUse {
    Reference,
    Preview,
    Stream,
}

fn frame_impl(
    service: &mut FfmsMediaService,
    number: usize,
    usage: FrameUse,
    buffer: Option<Arc<[u8]>>,
) -> Result<VideoFrame> {
    if service.video.is_none() && service.video_track < 0 {
        return Err(error("No hay vídeo abierto"));
    }
    if number >= service.frames {
        return Err(error(format!(
            "Fotograma {number} fuera de rango (0..{})",
            service.frames
        )));
    }
    let streaming = usage == FrameUse::Stream;
    if !streaming && let Some(cached) = service.cache.get(number) {
        return Ok(cached);
    }
    if streaming && let Some(ready) = service.cache.take(number) {
        return Ok(ready);
    }
    // The decoder may have been released while another one served the picture: it comes back on demand.
    ensure_video_source(service)?;
    let ptr = service
        .video
        .as_ref()
        .ok_or_else(|| error("No hay vídeo abierto"))?
        .ptr;
    let (w, h) = (service.encoded_w, service.encoded_h);
    if usage == FrameUse::Reference {
        // Keep FFMS2 as the independent reference renderer for analysis.
        if matches!(service.cpu_output, CpuOutput::Native(_)) {
            configure_output(&service.api, ptr, service.rgb64_output, w, h)?;
            service.cpu_output = CpuOutput::Probe;
        }
        return packed_frame(service, number, false, None);
    }

    let mut reference = None;
    let plan = match service.cpu_output {
        CpuOutput::Native(plan) => Some(plan),
        CpuOutput::Probe => {
            service.cpu_output = CpuOutput::Packed;
            if !service.rgb64_output
                && service.rotation == 0
                && service.flip == 0
                && (w, h) == (service.native_w, service.native_h)
                && w >= 32
                && w % 2 == 0
                && h % 2 == 0
                && let Some(reset) = service.api.reset_output
                && let Some(plan) = service
                    .input_format
                    .and_then(|input| yuv::Plan::for_input(&service.api, input))
            {
                reference = Some(packed_frame(service, number, true, None)?);
                // Dropping the packed output also releases its full-resolution scratch buffer.
                unsafe { reset(ptr) };
                service.cpu_output = CpuOutput::Native(plan);
                Some(plan)
            } else {
                None
            }
        }
        CpuOutput::Packed => None,
    };
    if let Some(plan) = plan {
        let bytes = w * h * 4;
        // As playback starts, reuse the paused picture that would otherwise
        // be discarded. Arc ownership is checked before writing below.
        let spare = buffer.or_else(|| {
            if streaming {
                service.cache.pop_oldest().map(|frame| frame.rgba)
            } else {
                service.cache.recycle(bytes)
            }
        });
        if streaming && service.cache.stats().0 != 0 {
            service.cache.clear();
        }
        let mut err = FfmsErrorInfo::new();
        let raw = unsafe { (service.api.get_frame)(ptr, number as i32, err.as_mut_ptr()).as_ref() };
        let mut pixels = spare
            .filter(|buf| {
                buf.len() == bytes && Arc::strong_count(buf) == 1 && Arc::weak_count(buf) == 0
            })
            .unwrap_or_else(|| {
                // SAFETY: zero is a valid u8. Allocate directly in the Arc,
                // avoiding a second full picture and copy on cold starts.
                unsafe { Arc::<[u8]>::new_zeroed_slice(bytes).assume_init() }
            });
        // SAFETY: the decoder stays exclusively borrowed until conversion completes.
        if let Some(frame) = raw
            && let Some(dst) = Arc::get_mut(&mut pixels)
            && unsafe { plan.convert(frame, w, h, dst) }
            && reference
                .as_ref()
                .is_none_or(|original| original.rgba == pixels)
        {
            if reference.is_some() && std::env::var_os("SNAPCUE_TRACE").is_some() {
                eprintln!("[video] FFMS2 native CPU conversion verified: {w}x{h}");
            }
            let frame = VideoFrame {
                number,
                pts: service.timecodes.get(number).copied().unwrap_or_default(),
                width: w as u32,
                height: h as u32,
                stride: w * 4,
                rgba: pixels,
            };
            if !streaming {
                service.cache.insert(number, frame.clone());
            }
            return Ok(frame);
        }
        // The runtime, chroma layout or format differed. Recover the same frame
        // with the original decoder before publishing anything to the window.
        configure_output(&service.api, ptr, service.rgb64_output, w, h)?;
        service.cpu_output = CpuOutput::Packed;
        if let Some(original) = reference {
            if !streaming {
                service.cache.insert(number, original.clone());
            }
            return Ok(original);
        }
        return packed_frame(service, number, streaming, Some(pixels));
    }
    if streaming && service.cache.stats().0 != 0 {
        service.cache.clear();
    }
    packed_frame(service, number, streaming, buffer)
}

fn packed_frame(
    service: &mut FfmsMediaService,
    number: usize,
    streaming: bool,
    buffer: Option<Arc<[u8]>>,
) -> Result<VideoFrame> {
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
    let straight = service.rotation == 0 && service.flip == 0;
    let bytes = w * h * 4;
    let reusable = if streaming {
        buffer
            .filter(|pixels| pixels.len() == bytes)
            .and_then(|mut pixels| {
                Arc::get_mut(&mut pixels)?;
                Some(pixels)
            })
    } else if straight || service.rgb64_output {
        service.cache.recycle(bytes)
    } else {
        None
    };
    // Most frames go straight into the evicted buffer, without an allocation or a temporary
    // packed copy. A transformed frame still follows the same flip/rotation mapping.
    let (data, out_w, out_h) = if service.rgb64_output {
        let (rows, stride) = frame_rows(raw, w, h, 8)?;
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
        let mut rgba = reusable.unwrap_or_else(|| Arc::from(vec![0u8; bytes]));
        hdr::convert_rows(
            rows,
            stride,
            Arc::get_mut(&mut rgba).expect("exclusive frame"),
            w,
            conversion,
        );
        if straight {
            (rgba, w, h)
        } else {
            flip_and_rotate(&rgba, w * 4, w, h, service.rotation, service.flip)
        }
    } else {
        let (rows, stride) = frame_rows(raw, w, h, 4)?;
        if straight && let Some(mut rgba) = reusable {
            let dst = Arc::get_mut(&mut rgba).expect("exclusive frame");
            if stride == w * 4 {
                dst.copy_from_slice(rows);
            } else {
                for (target, source) in dst.chunks_exact_mut(w * 4).zip(rows.chunks(stride)) {
                    target.copy_from_slice(&source[..w * 4]);
                }
            }
            (rgba, w, h)
        } else {
            flip_and_rotate(rows, stride, w, h, service.rotation, service.flip)
        }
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
    if !streaming {
        service.cache.insert(number, frame.clone());
    }
    Ok(frame)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frame_is_at_zero() {
        // Matroska whose video starts at 84 ms (B-frame delay): 84, 117, 151 ms.
        let mut late = vec![Time(84_000), Time(117_000), Time(151_000)];
        normalize_timecodes(&mut late);
        assert_eq!(late, vec![Time(0), Time(33_000), Time(67_000)]);
        let mut already = vec![Time(0), Time(40_000)];
        normalize_timecodes(&mut already);
        assert_eq!(already, vec![Time(0), Time(40_000)]);
        let mut empty: Vec<Time> = Vec::new();
        normalize_timecodes(&mut empty);
        assert!(empty.is_empty());
    }

    #[test]
    fn microsecond_timecode_conversion() {
        // 1/24000 time base: PTS ticks are 1/24 ms.
        let time_base = FFMS_TrackTimeBase {
            num: 1000,
            den: 24000,
        };
        assert_eq!(pts_to_micros(0, &time_base), 0);
        assert_eq!(pts_to_micros(24, &time_base), 1_000);
        assert_eq!(pts_to_micros(24_000, &time_base), 1_000_000);
        // 1/1000 time base (e.g. Matroska): Num = num*1000 = 1000, Den = 1000.
        let time_base = FFMS_TrackTimeBase {
            num: 1000,
            den: 1000,
        };
        assert_eq!(pts_to_micros(1500, &time_base), 1_500_000);
    }

    #[test]
    fn rotated_output_dimensions() {
        assert_eq!(output_dimensions(1920, 1080, 0), (1920, 1080));
        assert_eq!(output_dimensions(1920, 1080, 90), (1080, 1920));
        assert_eq!(output_dimensions(1920, 1080, -90), (1080, 1920));
        assert_eq!(output_dimensions(1920, 1080, 270), (1080, 1920));
        assert_eq!(output_dimensions(1920, 1080, 180), (1920, 1080));
    }

    fn pixels_2x2() -> Vec<u8> {
        // Row-major: A B / C D (two pixels per row, RGBA).
        vec![
            1, 1, 1, 1, 2, 2, 2, 2, // row 0: A(0,0) B(1,0)
            3, 3, 3, 3, 4, 4, 4, 4, // row 1: C(0,1) D(1,1)
        ]
    }

    #[test]
    fn rotation_180_maps_pixels() {
        let (out, w, h) = flip_and_rotate(&pixels_2x2(), 8, 2, 2, 180, 0);
        assert_eq!((w, h), (2, 2));
        let value = |index: usize| out[index * 4];
        assert_eq!([value(0), value(1), value(2), value(3)], [4, 3, 2, 1]);
    }

    #[test]
    fn rotation_90_swaps_dimensions() {
        let (out, w, h) = flip_and_rotate(&pixels_2x2(), 8, 2, 2, 90, 0);
        assert_eq!((w, h), (2, 2));
        let value = |index: usize| out[index * 4];
        // 90° clockwise: the bottom row becomes the left column (iPhone in portrait).
        assert_eq!([value(0), value(1), value(2), value(3)], [3, 1, 4, 2]);
    }

    #[test]
    fn equivalent_rotations_give_the_same_image() {
        // 90 and -270 are the same clockwise rotation; 270 and -90 are counterclockwise.
        let cw = flip_and_rotate(&pixels_2x2(), 8, 2, 2, 90, 0).0;
        assert_eq!(flip_and_rotate(&pixels_2x2(), 8, 2, 2, -270, 0).0, cw);
        let ccw = flip_and_rotate(&pixels_2x2(), 8, 2, 2, 270, 0).0;
        assert_eq!(flip_and_rotate(&pixels_2x2(), 8, 2, 2, -90, 0).0, ccw);
        assert_ne!(cw, ccw);
        let upside = flip_and_rotate(&pixels_2x2(), 8, 2, 2, 180, 0).0;
        assert_eq!(flip_and_rotate(&pixels_2x2(), 8, 2, 2, -180, 0).0, upside);
        assert_eq!(flip_and_rotate(&pixels_2x2(), 8, 2, 2, 720, 0).0, flip_and_rotate(&pixels_2x2(), 8, 2, 2, 0, 0).0);
    }

    #[test]
    fn vertical_flip_swaps_rows() {
        let (out, w, h) = flip_and_rotate(&pixels_2x2(), 8, 2, 2, 0, -1);
        assert_eq!((w, h), (2, 2));
        let value = |index: usize| out[index * 4];
        assert_eq!([value(0), value(1), value(2), value(3)], [3, 4, 1, 2]);
    }

    #[test]
    fn horizontal_flip_swaps_columns() {
        let (out, w, h) = flip_and_rotate(&pixels_2x2(), 8, 2, 2, 0, 1);
        assert_eq!((w, h), (2, 2));
        let value = |index: usize| out[index * 4];
        assert_eq!([value(0), value(1), value(2), value(3)], [2, 1, 4, 3]);
    }

    /// Test image with distinct bytes (including alpha) to detect any offset.
    fn pattern(width: usize, height: usize) -> Vec<u8> {
        (0..width * height * 4).map(|i| ((i * 37 + i / 7) % 251) as u8).collect()
    }

    #[test]
    fn flip_and_rotate_matches_the_two_pass_reference_byte_for_byte() {
        let sizes = [(1, 1), (1, 5), (5, 1), (2, 2), (3, 2), (7, 4), (4, 7), (9, 5), (16, 9)];
        let rotations = [0, 90, 180, 270, -90, -180, -270, 450, 720, 45];
        let flips = [0, 1, -1, 3];
        for (w, h) in sizes {
            let packed = pattern(w, h);
            for rotation in rotations {
                for flip in flips {
                    let expected = flip_and_rotate_reference(packed.clone(), w, h, rotation, flip);
                    let actual = flip_and_rotate(&packed, w * 4, w, h, rotation, flip);
                    assert_eq!(
                        (actual.1, actual.2),
                        (expected.1, expected.2),
                        "dimensiones {w}x{h}, giro {rotation}, volteo {flip}"
                    );
                    assert_eq!(
                        &actual.0[..],
                        &expected.0[..],
                        "píxeles {w}x{h}, giro {rotation}, volteo {flip}"
                    );
                }
            }
        }
    }

    #[test]
    fn flip_and_rotate_reads_padded_strides_like_packed_rows() {
        for (w, h) in [(3usize, 2usize), (5, 3), (2, 5)] {
            let row = w * 4;
            let stride = row + 12;
            let packed = pattern(w, h);
            let mut padded = vec![0xEEu8; stride * h];
            for y in 0..h {
                padded[y * stride..y * stride + row].copy_from_slice(&packed[y * row..(y + 1) * row]);
            }
            for rotation in [0, 90, 180, 270] {
                for flip in [0, 1, -1] {
                    let expected = flip_and_rotate_reference(packed.clone(), w, h, rotation, flip);
                    let actual = flip_and_rotate(&padded, stride, w, h, rotation, flip);
                    assert_eq!(
                        &actual.0[..],
                        &expected.0[..],
                        "stride {stride}, giro {rotation}, volteo {flip}"
                    );
                }
            }
        }
    }

    #[test]
    fn frame_rows_exposes_only_the_bytes_of_each_row() {
        // Two RGBA pixels per row (8 bytes) with 8 bytes of padding: 3 rows take 2*16 + 8 bytes.
        let buffer = [0u8; 40];
        let mut frame: FFMS_Frame = unsafe { std::mem::zeroed() };
        frame.data[0] = buffer.as_ptr();
        frame.linesize[0] = 16;
        let (rows, stride) = frame_rows(&frame, 2, 3, 4).unwrap();
        assert_eq!(stride, 16);
        assert_eq!(rows.len(), 2 * 16 + 8);
        assert!(frame_rows(&frame, 2, 0, 4).is_ok());
        // Five RGBA pixels (20 bytes) do not fit in a stride of 16.
        assert!(frame_rows(&frame, 5, 1, 4).is_err(), "stride menor que la fila");
    }

    #[test]
    fn index_name_changes_with_identity() {
        let first = index_file_name(r"C:\v\a.mkv", &FileIdentity { size: 100, mtime_nanos: 1 });
        let second = index_file_name(r"C:\v\a.mkv", &FileIdentity { size: 100, mtime_nanos: 1 });
        let third = index_file_name(r"C:\v\a.mkv", &FileIdentity { size: 101, mtime_nanos: 1 });
        let fourth = index_file_name(r"C:\v\b.mkv", &FileIdentity { size: 100, mtime_nanos: 1 });
        assert_eq!(first, second);
        assert_ne!(first, third);
        assert_ne!(first, fourth);
        assert!(first.ends_with("_100_1.ffindex"));
    }

    #[test]
    fn pack_frame_copies_rows_without_padding_for_any_pixel_size() {
        // Width 3, stride with 8 bytes of padding per row: only the pixels are copied.
        for bytes_per_pixel in [4usize, 8] {
            let row = 3 * bytes_per_pixel;
            let stride = row + 8;
            let mut buffer = vec![0xEEu8; stride * 2];
            for y in 0..2 {
                for x in 0..row {
                    buffer[y * stride + x] = (y * 100 + x) as u8;
                }
            }
            // SAFETY: an FFMS_Frame with all fields zeroed is valid (null pointers).
            let mut frame: FFMS_Frame = unsafe { std::mem::zeroed() };
            frame.data[0] = buffer.as_ptr();
            frame.linesize[0] = stride as c_int;
            let packed = pack_frame(&frame, 3, 2, bytes_per_pixel).unwrap();
            assert_eq!(packed.len(), row * 2);
            let expected: Vec<u8> = (0..2)
                .flat_map(|y| (0..row).map(move |x| (y * 100 + x) as u8))
                .collect();
            assert_eq!(packed, expected, "bytes por píxel {bytes_per_pixel}");
        }
    }

    #[test]
    fn pack_frame_rejects_stride_smaller_than_a_row() {
        let buffer = [0u8; 16];
        let mut frame: FFMS_Frame = unsafe { std::mem::zeroed() };
        frame.data[0] = buffer.as_ptr();
        frame.linesize[0] = 8;
        assert!(pack_frame(&frame, 3, 1, 8).is_err());
    }

    #[test]
    fn bit_depth_comes_from_the_pixel_format_name() {
        // Fake identifiers: FFmpeg's only matter for the comparison.
        let ids = |name: &str| match name {
            "yuv420p" => 0,
            "yuv420p10le" => 62,
            "p010le" => 161,
            "yuv420p12le" => 123,
            _ => -1,
        };
        assert_eq!(bit_depth_for_pix_fmt(0, ids), 8);
        assert_eq!(bit_depth_for_pix_fmt(62, ids), 10);
        assert_eq!(bit_depth_for_pix_fmt(161, ids), 10);
        assert_eq!(bit_depth_for_pix_fmt(123, ids), 12);
        // Unknown format (or one without an identifier) counts as 8 bits.
        assert_eq!(bit_depth_for_pix_fmt(-1, ids), 8);
        assert_eq!(bit_depth_for_pix_fmt(999, ids), 8);
    }

    #[test]
    fn peak_prefers_content_light_level_over_mastering_luminance() {
        assert_eq!(peak_nits_from_metadata(Some(950), Some(1000.0)), Some(950.0));
        assert_eq!(peak_nits_from_metadata(Some(0), Some(1000.0)), Some(1000.0));
        assert_eq!(peak_nits_from_metadata(None, Some(4000.0)), Some(4000.0));
        assert_eq!(peak_nits_from_metadata(None, None), None);
        assert_eq!(peak_nits_from_metadata(Some(0), Some(0.0)), None);
        assert_eq!(peak_nits_from_metadata(None, Some(f64::NAN)), None);
    }
}

/// Per-stage measurement of the frame cost (ignored by default; it only measures, it does not check
/// results). Run with:
/// `cargo test --release -p snapcue-media measure_frame_stages -- --ignored --nocapture`
#[cfg(test)]
mod frame_cost {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    /// Measured passes per clip (72 frames per pass on the 3 s clips at 24 fps),
    /// preceded by a warm-up pass that is not counted.
    const PASSES: usize = 4;

    fn ffmpeg(args: &[String]) {
        let program = std::env::var("SNAPCUE_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_owned());
        let status = std::process::Command::new(&program)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .status()
            .unwrap_or_else(|e| panic!("no se pudo ejecutar {program}: {e}"));
        assert!(status.success(), "ffmpeg falló con {args:?}");
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// Synthetic 3 s clips in `dir`: 1080p H.264, 4K HEVC 10-bit and 1080p with
    /// a 90-degree screen rotation metadata (portrait on playback).
    fn generate_clips(dir: &Path) -> Vec<(&'static str, PathBuf, &'static str)> {
        let h264 = dir.join("clip_1080p_h264.mp4");
        let hevc = dir.join("clip_4k_hevc10.mp4");
        let base = dir.join("base_1080p.mp4");
        let vertical = dir.join("clip_vertical_rot90.mp4");
        let lavfi = |size: &str| {
            vec![
                "-f".to_owned(),
                "lavfi".to_owned(),
                "-i".to_owned(),
                format!("testsrc2=size={size}:rate=24"),
                "-t".to_owned(),
                "3".to_owned(),
            ]
        };
        let mut args = lavfi("1920x1080");
        args.extend(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p"].map(str::to_owned));
        args.push(text(&h264));
        ffmpeg(&args);

        let mut args = lavfi("3840x2160");
        args.extend(
            ["-c:v", "libx265", "-preset", "ultrafast", "-crf", "24", "-pix_fmt", "yuv420p10le", "-x265-params", "log-level=error"]
                .map(str::to_owned),
        );
        args.push(text(&hevc));
        ffmpeg(&args);

        // High bitrate case (~86 Mbps, noise): decoding costs more than in the testsrc2 clips.
        let noisy = dir.join("clip_4k_hevc10_ruido.mp4");
        ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "color=c=gray:s=3840x2160:r=24,noise=alls=60:allf=t+u",
            "-t",
            "3",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-b:v",
            "80M",
            "-maxrate",
            "80M",
            "-bufsize",
            "160M",
            "-pix_fmt",
            "yuv420p10le",
            "-x265-params",
            "log-level=error",
            text(&noisy).as_str(),
        ].map(str::to_owned));

        let mut args = lavfi("1920x1080");
        args.extend(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p"].map(str::to_owned));
        args.push(text(&base));
        ffmpeg(&args);
        // The rotation is written as a display matrix (remux input, `-c copy`).
        ffmpeg(&[
            "-display_rotation:v:0".to_owned(),
            "-90".to_owned(),
            "-i".to_owned(),
            text(&base),
            "-c".to_owned(),
            "copy".to_owned(),
            text(&vertical),
        ]);
        vec![
            ("1080p H.264", h264, "yuv420p"),
            ("4K HEVC 10 bits", hevc, "yuv420p10le"),
            ("4K HEVC ruido 86M", noisy, "yuv420p10le"),
            ("1080p rotado 90", vertical, "yuv420p"),
        ]
    }

    /// (media, p95) with the range by the nearest-rank method.
    fn summarize(mut ms: Vec<f64>) -> (f64, f64) {
        ms.sort_by(|a, b| a.partial_cmp(b).expect("tiempos finitos"));
        let mean = ms.iter().sum::<f64>() / ms.len() as f64;
        let rank = ((ms.len() as f64) * 0.95).ceil() as usize;
        (mean, ms[rank.clamp(1, ms.len()) - 1])
    }

    fn ms_since(start: Instant) -> f64 {
        start.elapsed().as_secs_f64() * 1000.0
    }

    #[test]
    #[ignore = "medición de rendimiento: cargo test --release -p snapcue-media measure_frame_stages -- --ignored --nocapture"]
    fn measure_frame_stages() {
        let dll = discover_dll().expect("ffms2.dll (SNAPCUE_FFMS2_DLL)");
        let work = tempfile::tempdir().expect("directorio temporal");
        let cache_dir = work.path().join("cache");
        std::fs::create_dir_all(&cache_dir).expect("caché de índices");
        let clips = generate_clips(work.path());

        println!("etapas en ms, media/p95 sobre {PASSES} pasadas tras 1 de calentamiento");
        println!(
            "{:<18} {:<12} {:>13} {:>13} {:>13} {:>13}",
            "clip", "salida", "decode nativo", "decode+RGBA", "giro+escritura", "frame() total"
        );
        for (name, path, native_format) in &clips {
            // Decoding without conversion: the same clip with the output in its native format.
            let mut native_service = FfmsMediaService::with_dll(&dll).expect("cargar ffms2");
            native_service
                .open(path, &cache_dir, &Cancellation::default())
                .expect("abrir clip");
            let native_id = pix_fmt_id(&native_service.api, native_format);
            assert!(native_id >= 0, "formato {native_format} desconocido");
            let native_video = native_service.video.as_ref().expect("vídeo abierto").ptr;
            let mut native_err = FfmsErrorInfo::new();
            let formats = [native_id, -1];
            let configured = unsafe {
                (native_service.api.set_output_format_v2)(
                    native_video,
                    formats.as_ptr(),
                    native_service.encoded_w as c_int,
                    native_service.encoded_h as c_int,
                    ffi::FFMS_RESIZER_BICUBIC,
                    native_err.as_mut_ptr(),
                )
            };
            assert_eq!(configured, 0, "salida nativa para {name}");
            let native_frames = native_service.frames;
            let native_api = Arc::clone(&native_service.api);
            let mut native_decode = Vec::new();
            for pass in 0..=PASSES {
                for number in 0..native_frames {
                    let mut err = FfmsErrorInfo::new();
                    let start = Instant::now();
                    let raw = unsafe { (native_api.get_frame)(native_video, number as i32, err.as_mut_ptr()) };
                    let elapsed = ms_since(start);
                    assert!(!raw.is_null(), "decodificar nativo {number}");
                    if pass > 0 {
                        native_decode.push(elapsed);
                    }
                }
            }
            drop(native_service);

            let mut service = FfmsMediaService::with_dll(&dll).expect("cargar ffms2");
            service
                .open(path, &cache_dir, &Cancellation::default())
                .expect("abrir clip");
            let frames = service.frames;
            let (w, h) = (service.encoded_w, service.encoded_h);
            let (rotation, flip) = (service.rotation, service.flip);
            let api = Arc::clone(&service.api);
            let video = service.video.as_ref().expect("vídeo abierto").ptr;

            let (mut decode, mut transform) = (Vec::new(), Vec::new());
            let mut output = (0, 0);
            let mut verified = 0usize;
            for pass in 0..=PASSES {
                for number in 0..frames {
                    let mut err = FfmsErrorInfo::new();
                    let start = Instant::now();
                    let raw = unsafe { (api.get_frame)(video, number as i32, err.as_mut_ptr()) };
                    let decoded = ms_since(start);
                    assert!(!raw.is_null(), "decodificar {number}");
                    let raw = unsafe { &*raw };

                    if pass == 0 {
                        // Bit-for-bit check against the two-pass reference, with real data.
                        let packed = pack_frame(raw, w, h, 4).expect("empaquetar");
                        let expected = flip_and_rotate_reference(packed, w, h, rotation, flip);
                        let (rows, stride) = frame_rows(raw, w, h, 4).expect("filas");
                        let actual = flip_and_rotate(rows, stride, w, h, rotation, flip);
                        assert_eq!((actual.1, actual.2), (expected.1, expected.2), "dimensiones de {number}");
                        assert!(actual.0[..] == expected.0[..], "fotograma {number} distinto de la referencia");
                        verified += 1;
                    }

                    let start = Instant::now();
                    let (rows, stride) = frame_rows(raw, w, h, 4).expect("filas");
                    let (data, out_w, out_h) = flip_and_rotate(rows, stride, w, h, rotation, flip);
                    let transformed = ms_since(start);
                    output = (out_w, out_h);
                    black_box(&data);
                    if pass > 0 {
                        decode.push(decoded);
                        transform.push(transformed);
                    }
                }
            }
            println!("  {name}: {verified} fotogramas comprobados bit a bit contra la referencia");

            service.set_frame_cache_bytes(0);
            let mut total = Vec::new();
            for pass in 0..=PASSES {
                for number in 0..frames {
                    let start = Instant::now();
                    let frame = service.frame(number).expect("fotograma");
                    let elapsed = ms_since(start);
                    black_box(&frame);
                    if pass > 0 {
                        total.push(elapsed);
                    }
                }
            }

            let cell = |samples: Vec<f64>| {
                let (mean, p95) = summarize(samples);
                format!("{mean:6.2}/{p95:6.2}")
            };
            println!(
                "{:<18} {:<12} {:>13} {:>13} {:>13} {:>13}",
                name,
                format!("{}x{}", output.0, output.1),
                cell(native_decode),
                cell(decode),
                cell(transform),
                cell(total),
            );
            println!("  {name}: codificado {w}x{h}, rotación {rotation}, volteo {flip}, {frames} fotogramas");
        }
    }

    /// 4K 10-bit HDR PQ clip (3 s): the most expensive case, with the rgba64 to RGBA8 conversion and the
    /// tone mapping on the CPU.
    fn generate_hdr_4k(dir: &Path) -> PathBuf {
        let output = dir.join("clip_4k_hdr_pq10.mp4");
        let mut args: Vec<String> = [
            "-f", "lavfi", "-i", "testsrc2=size=3840x2160:rate=24", "-t", "3", "-c:v", "libx265",
            "-preset", "ultrafast", "-crf", "24", "-pix_fmt", "yuv420p10le", "-x265-params",
            "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:log-level=error",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        args.push(text(&output));
        ffmpeg(&args);
        output
    }

    /// Full `frame()` (decoding, conversion, rescaling, rotation and copy) on the 4K clips
    /// at full size and with the preview at 1920 and 1280 wide. The frame cache
    /// is disabled: each call decodes. Each row measures the indicated output.
    #[test]
    #[ignore = "medición de rendimiento: cargo test --release -p snapcue-media measure_preview_frame_cost -- --ignored --nocapture"]
    fn measure_preview_frame_cost() {
        let dll = discover_dll().expect("ffms2.dll (SNAPCUE_FFMS2_DLL)");
        let work = tempfile::tempdir().expect("directorio temporal");
        let cache_dir = work.path().join("cache");
        std::fs::create_dir_all(&cache_dir).expect("caché de índices");
        let mut clips: Vec<(&str, PathBuf)> = generate_clips(work.path())
            .into_iter()
            .filter(|(name, _, _)| name.contains("4K"))
            .map(|(name, path, _)| (name, path))
            .collect();
        clips.push(("4K HDR PQ 10 bits", generate_hdr_4k(work.path())));

        println!("frame() completo en ms, media/p95 sobre {PASSES} pasadas tras 1 de calentamiento, caché desactivada");
        println!("{:<20} {:<12} {:>12} {:>12} {:>12}", "clip", "vista previa", "salida", "media", "p95");
        for (name, path) in &clips {
            for max_width in [0u32, 1920, 1280] {
                let mut service = FfmsMediaService::with_dll(&dll).expect("cargar ffms2");
                service.set_preview_max_width(max_width);
                let info = service
                    .open(path, &cache_dir, &Cancellation::default())
                    .expect("abrir clip");
                service.set_frame_cache_bytes(0);
                let mut total = Vec::new();
                let mut output = (0, 0);
                for pass in 0..=PASSES {
                    for number in 0..info.frames {
                        let start = Instant::now();
                        let frame = service.frame(number).expect("fotograma");
                        let elapsed = ms_since(start);
                        output = (frame.width, frame.height);
                        black_box(&frame);
                        if pass > 0 {
                            total.push(elapsed);
                        }
                    }
                }
                let (mean, p95) = summarize(total);
                let label = if max_width == 0 { "completa".to_owned() } else { format!("{max_width} px") };
                println!(
                    "{:<20} {:<12} {:>12} {:>12.2} {:>12.2}",
                    name,
                    label,
                    format!("{}x{}", output.0, output.1),
                    mean,
                    p95
                );
            }
        }
    }
}

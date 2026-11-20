//! Hardware video decoding (D3D11VA) with libavcodec, the way
//! LAV Filters and MPC-HC do: libavcodec asks the GPU driver for the decoder
//! (NVDEC/DXVA/QSV depending on the adapter). It does not use Media Foundation.
//!
//! The C logic lives in `csrc/hwdec.c` (flat API, opaque handle). This module
//! wraps it with memory safety and `Drop`.
//!
//! Without FFmpeg (`SNAPCUE_FFMPEG_DIR` does not point to a valid installation) the
//! crate builds as a stub: [`HWDEC_AVAILABLE`] is `false` and
//! [`HwDecoder::open`] returns [`HwError::Unavailable`].

use searsub_contracts::t;
use std::path::Path;

#[cfg(not(no_hwdec))]
mod ffi;

#[cfg(not(no_hwdec))]
use std::ffi::{CString, c_char, c_int};
#[cfg(not(no_hwdec))]
use std::ptr::NonNull;

/// `true` if the crate was built with FFmpeg linked.
pub const HWDEC_AVAILABLE: bool = cfg!(not(no_hwdec));

/// Size of the buffer where the C layer writes the error text.
#[cfg(not(no_hwdec))]
const ERR_LEN: usize = 512;

pub type Result<T> = std::result::Result<T, HwError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HwError {
    Unavailable,
    InvalidPath(String),
    Argument(String),
    Open(String),
    Codec(String),
    Decode(String),
    Seek(String),
    Transfer(String),
    Format(String),
    Alloc(String),
}

impl std::fmt::Display for HwError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HwError::Unavailable => f.write_str(&t!(
                "decodificación por hardware no disponible: FFmpeg no está configurado (SNAPCUE_FFMPEG_DIR)"
            )),
            HwError::InvalidPath(detail) => {
                write!(f, "{}: {detail}", t!("ruta no válida"))
            }
            HwError::Argument(detail) => {
                write!(f, "{}: {detail}", t!("argumento inválido"))
            }
            HwError::Open(detail) => {
                write!(f, "{}: {detail}", t!("no se pudo abrir el medio"))
            }
            HwError::Codec(detail) => {
                write!(f, "{}: {detail}", t!("decodificador no disponible"))
            }
            HwError::Decode(detail) => {
                write!(f, "{}: {detail}", t!("error de decodificación"))
            }
            HwError::Seek(detail) => {
                write!(f, "{}: {detail}", t!("error de seek"))
            }
            HwError::Transfer(detail) => {
                write!(f, "{}: {detail}", t!("copia de GPU a RAM fallida"))
            }
            HwError::Format(detail) => {
                write!(f, "{}: {detail}", t!("formato de píxel no soportado"))
            }
            HwError::Alloc(detail) => {
                write!(f, "{}: {detail}", t!("sin memoria"))
            }
        }
    }
}

impl std::error::Error for HwError {}

/// Video metadata after opening it.
#[derive(Debug, Clone, PartialEq)]
pub struct HwInfo {
    /// Encoded dimensions (without applying the rotation).
    pub width: u32,
    pub height: u32,
    /// Average frames per second of the stream.
    pub fps: f64,
    pub duration_us: i64,
    /// libavcodec codec name, e.g. `h264` or `hevc`.
    pub codec: String,
    /// `true` if the frames are decoded on the GPU (D3D11VA).
    pub hardware: bool,
    /// Source pixel format: `nv12`/`p010le` with hardware (surface
    /// format) or `yuv420p`/`yuv420p10le` with software.
    pub pix_fmt: String,
    /// Presentation rotation in degrees as reported by ffprobe
    /// (`av_display_rotation_get`, counter-clockwise). It is 0 without a matrix.
    pub rotation: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// NV12: Y and interleaved UV, 8 bits per component.
    Nv12,
    /// P010: like NV12 but 10 bits in the high part of each 16 bits.
    P010,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt601,
    Bt709,
    Bt2020,
}

/// Decoded frame copied to RAM.
///
/// The planes keep FFmpeg's stride (`y_stride`, `uv_stride` in bytes),
/// which may be larger than the useful width. The UV plane has `ceil(height / 2)`
/// rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HwFrame {
    /// Presentation instant in microseconds on the container's own timeline
    /// (the first frame may be after zero; see `csrc/hwdec.c`).
    pub pts_us: i64,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub y_plane: Vec<u8>,
    pub uv_plane: Vec<u8>,
    pub y_stride: usize,
    pub uv_stride: usize,
    pub matrix: ColorMatrix,
    pub full_range: bool,
}

/// Decoder for a file with its main video track.
#[cfg(not(no_hwdec))]
pub struct HwDecoder {
    raw: NonNull<ffi::HwdecCtx>,
    info: HwInfo,
}

/// Without FFmpeg there is no decoder: the type is uninhabitable.
#[cfg(no_hwdec)]
pub enum HwDecoder {}

// The FFmpeg context is not shared nor used from two threads at once;
// it can be moved from one thread to another. It is not Sync.
#[cfg(not(no_hwdec))]
unsafe impl Send for HwDecoder {}

#[cfg(not(no_hwdec))]
fn c_buf_to_string(buf: &[c_char]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let bytes: Vec<u8> = buf[..len].iter().map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(not(no_hwdec))]
fn map_error(code: c_int, err: &[c_char]) -> HwError {
    let msg = c_buf_to_string(err);
    match code {
        ffi::HWDEC_ERR_ARG => HwError::Argument(msg),
        ffi::HWDEC_ERR_OPEN => HwError::Open(msg),
        ffi::HWDEC_ERR_CODEC => HwError::Codec(msg),
        ffi::HWDEC_ERR_DECODE => HwError::Decode(msg),
        ffi::HWDEC_ERR_SEEK => HwError::Seek(msg),
        ffi::HWDEC_ERR_XFER => HwError::Transfer(msg),
        ffi::HWDEC_ERR_FMT => HwError::Format(msg),
        ffi::HWDEC_ERR_ALLOC => HwError::Alloc(msg),
        _ => HwError::Decode(msg),
    }
}

#[cfg(not(no_hwdec))]
fn plane_len(stride: i32, rows: i32) -> Result<usize> {
    if stride <= 0 || rows <= 0 {
        return Err(HwError::Decode(searsub_contracts::tf!(
            "plano inválido: stride {stride}, filas {rows}",
            stride = stride,
            rows = rows
        )));
    }
    Ok(stride as usize * rows as usize)
}

/// Can the FFmpeg DLLs be loaded now? It is false in a stub and when they are missing next to the executable (the
/// executable loads them lazily: calling `HwDecoder::open` without them would close the program).
#[cfg(all(not(no_hwdec), windows))]
pub fn available() -> bool {
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut std::ffi::c_void;
    }
    ["avcodec-62.dll", "avformat-62.dll", "avutil-60.dll", "swscale-9.dll"].iter().all(|name| {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: zero-terminated name; the DLL stays loaded (the decoder will use it).
        !unsafe { LoadLibraryW(wide.as_ptr()) }.is_null()
    })
}

#[cfg(any(no_hwdec, not(windows)))]
pub fn available() -> bool {
    false
}

#[cfg(not(no_hwdec))]
impl HwDecoder {
    /// Opens `path`, chooses the best video track and creates the decoder.
    ///
    /// With `prefer_hw` it tries D3D11VA. If the device, the codec or the
    /// driver does not support it, it reopens the file in software. [`HwInfo::hardware`]
    /// indicates the result.
    pub fn open(path: &Path, prefer_hw: bool) -> Result<Self> {
        if !available() {
            return Err(HwError::Unavailable);
        }
        let utf8 = path
            .to_str()
            .ok_or_else(|| HwError::InvalidPath(path.display().to_string()))?;
        let c_path = CString::new(utf8)
            .map_err(|_| HwError::InvalidPath(utf8.to_owned()))?;

        let mut raw: *mut ffi::HwdecCtx = std::ptr::null_mut();
        let mut err = [0 as c_char; ERR_LEN];
        // SAFETY: valid pointers during the call; the C layer writes at most
        // `ERR_LEN` bytes including the terminator.
        let rc = unsafe {
            ffi::hwdec_open(
                c_path.as_ptr(),
                c_int::from(prefer_hw),
                &mut raw,
                err.as_mut_ptr(),
                ERR_LEN as c_int,
            )
        };
        if rc < 0 {
            return Err(map_error(rc, &err));
        }
        let raw = NonNull::new(raw)
            .ok_or_else(|| HwError::Open(t!("la capa C no devolvió contexto")))?;

        // SAFETY: `raw` is a freshly created and valid context.
        let mut ci: ffi::HwdecInfo = unsafe { std::mem::zeroed() };
        unsafe { ffi::hwdec_get_info(raw.as_ptr(), &mut ci) };
        let info = HwInfo {
            width: ci.width.max(0) as u32,
            height: ci.height.max(0) as u32,
            fps: ci.fps,
            duration_us: ci.duration_us,
            codec: c_buf_to_string(&ci.codec),
            hardware: ci.hardware != 0,
            pix_fmt: c_buf_to_string(&ci.pix_fmt),
            rotation: ci.rotation,
        };
        Ok(Self { raw, info })
    }

    /// Metadata of the open video.
    pub fn info(&self) -> HwInfo {
        self.info.clone()
    }

    /// Positions the decoder so that the next [`next_frame`] returns
    /// the frame shown at `target_us` (last one with PTS <= target).
    ///
    /// [`next_frame`]: HwDecoder::next_frame
    pub fn seek(&mut self, target_us: i64) -> Result<()> {
        let mut err = [0 as c_char; ERR_LEN];
        // SAFETY: `self.raw` is valid until `Drop`.
        let rc = unsafe {
            ffi::hwdec_seek(self.raw.as_ptr(), target_us, err.as_mut_ptr(), ERR_LEN as c_int)
        };
        if rc < 0 {
            return Err(map_error(rc, &err));
        }
        Ok(())
    }

    /// Next frame in presentation order; `None` at the end.
    pub fn next_frame(&mut self) -> Result<Option<HwFrame>> {
        let mut meta: ffi::HwdecFrame = unsafe { std::mem::zeroed() };
        let mut err = [0 as c_char; ERR_LEN];
        // SAFETY: `self.raw` is valid; `meta` and `err` are writable.
        let rc = unsafe {
            ffi::hwdec_next_frame(self.raw.as_ptr(), &mut meta, err.as_mut_ptr(), ERR_LEN as c_int)
        };
        if rc == ffi::HWDEC_EOF {
            return Ok(None);
        }
        if rc < 0 {
            return Err(map_error(rc, &err));
        }

        let y_len = plane_len(meta.linesize[0], meta.rows[0])?;
        let uv_len = plane_len(meta.linesize[1], meta.rows[1])?;
        // SAFETY: the planes belong to the context until the next call
        // to next_frame; they are copied here before calling again.
        let (y_ptr, uv_ptr) = unsafe {
            (
                ffi::hwdec_plane(self.raw.as_ptr(), 0),
                ffi::hwdec_plane(self.raw.as_ptr(), 1),
            )
        };
        if y_ptr.is_null() || uv_ptr.is_null() {
            return Err(HwError::Decode(t!("fotograma sin planos")));
        }
        // SAFETY: `y_ptr`/`uv_ptr` point to `stride * rows` valid bytes,
        // per the contract of hwdec_next_frame.
        let y_plane = unsafe { std::slice::from_raw_parts(y_ptr, y_len) }.to_vec();
        let uv_plane = unsafe { std::slice::from_raw_parts(uv_ptr, uv_len) }.to_vec();

        Ok(Some(HwFrame {
            pts_us: meta.pts_us,
            width: meta.width.max(0) as u32,
            height: meta.height.max(0) as u32,
            format: if meta.p010 != 0 { PixelFormat::P010 } else { PixelFormat::Nv12 },
            y_plane,
            uv_plane,
            y_stride: meta.linesize[0] as usize,
            uv_stride: meta.linesize[1] as usize,
            matrix: match meta.matrix {
                1 => ColorMatrix::Bt709,
                2 => ColorMatrix::Bt2020,
                _ => ColorMatrix::Bt601,
            },
            full_range: meta.full_range != 0,
        }))
    }
}

#[cfg(not(no_hwdec))]
impl Drop for HwDecoder {
    fn drop(&mut self) {
        // SAFETY: `raw` was obtained from hwdec_open and is not freed anywhere else.
        unsafe { ffi::hwdec_close(self.raw.as_ptr()) };
    }
}

#[cfg(no_hwdec)]
impl HwDecoder {
    pub fn open(_path: &Path, _prefer_hw: bool) -> Result<Self> {
        Err(HwError::Unavailable)
    }

    pub fn info(&self) -> HwInfo {
        match *self {}
    }

    pub fn seek(&mut self, _target_us: i64) -> Result<()> {
        match *self {}
    }

    pub fn next_frame(&mut self) -> Result<Option<HwFrame>> {
        match *self {}
    }
}

/// Converts an NV12/P010 frame to 8-bit RGBA (without scaling) with swscale.
/// The matrix and range come from the frame itself.
#[cfg(not(no_hwdec))]
pub fn to_rgba(frame: &HwFrame) -> Result<Vec<u8>> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let (bps, p010) = match frame.format {
        PixelFormat::Nv12 => (1usize, 0),
        PixelFormat::P010 => (2usize, 1),
    };
    if w == 0 || h == 0 {
        return Err(HwError::Argument(t!("fotograma vacío")));
    }
    let y_row = w * bps;
    let uv_row = 2 * w.div_ceil(2) * bps;
    let uv_rows = h.div_ceil(2);
    if frame.y_stride < y_row
        || frame.uv_stride < uv_row
        || frame.y_plane.len() < frame.y_stride * h
        || frame.uv_plane.len() < frame.uv_stride * uv_rows
    {
        return Err(HwError::Argument(t!("planos más pequeños que el fotograma")));
    }

    let matrix = match frame.matrix {
        ColorMatrix::Bt601 => 0,
        ColorMatrix::Bt709 => 1,
        ColorMatrix::Bt2020 => 2,
    };
    let mut out = vec![0u8; w * h * 4];
    let mut err = [0 as c_char; ERR_LEN];
    // SAFETY: the lengths were checked above; `out` has w*h*4 bytes.
    let rc = unsafe {
        ffi::hwdec_yuv_to_rgba(
            w as c_int,
            h as c_int,
            p010,
            matrix,
            c_int::from(frame.full_range),
            frame.y_plane.as_ptr(),
            frame.y_stride as c_int,
            frame.uv_plane.as_ptr(),
            frame.uv_stride as c_int,
            out.as_mut_ptr(),
            (w * 4) as c_int,
            err.as_mut_ptr(),
            ERR_LEN as c_int,
        )
    };
    if rc < 0 {
        return Err(map_error(rc, &err));
    }
    Ok(out)
}

#[cfg(no_hwdec)]
pub fn to_rgba(_frame: &HwFrame) -> Result<Vec<u8>> {
    Err(HwError::Unavailable)
}

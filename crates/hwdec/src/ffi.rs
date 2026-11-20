//! FFI declarations for `csrc/hwdec.h`. The `repr(C)` types mirror the field order
//! of the header; bindgen is not used so as not to depend on libclang.

use std::os::raw::{c_char, c_int};

pub const HWDEC_EOF: c_int = 1;
pub const HWDEC_ERR_ARG: c_int = -1;
pub const HWDEC_ERR_OPEN: c_int = -2;
pub const HWDEC_ERR_CODEC: c_int = -3;
pub const HWDEC_ERR_DECODE: c_int = -4;
pub const HWDEC_ERR_SEEK: c_int = -5;
pub const HWDEC_ERR_XFER: c_int = -6;
pub const HWDEC_ERR_FMT: c_int = -7;
pub const HWDEC_ERR_ALLOC: c_int = -8;

/// Opaque context of the C layer.
#[repr(C)]
pub struct HwdecCtx {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HwdecInfo {
    pub width: i32,
    pub height: i32,
    pub fps: f64,
    pub duration_us: i64,
    pub hardware: i32,
    pub rotation: i32,
    pub codec: [c_char; 32],
    pub pix_fmt: [c_char; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HwdecFrame {
    pub pts_us: i64,
    pub width: i32,
    pub height: i32,
    pub p010: i32,
    pub matrix: i32,
    pub full_range: i32,
    pub linesize: [i32; 2],
    pub rows: [i32; 2],
}

unsafe extern "C" {
    pub fn hwdec_open(
        path_utf8: *const c_char,
        prefer_hw: c_int,
        out: *mut *mut HwdecCtx,
        err: *mut c_char,
        err_len: c_int,
    ) -> c_int;
    pub fn hwdec_close(h: *mut HwdecCtx);
    pub fn hwdec_get_info(h: *const HwdecCtx, info: *mut HwdecInfo);
    pub fn hwdec_seek(h: *mut HwdecCtx, target_us: i64, err: *mut c_char, err_len: c_int)
    -> c_int;
    pub fn hwdec_next_frame(
        h: *mut HwdecCtx,
        frame: *mut HwdecFrame,
        err: *mut c_char,
        err_len: c_int,
    ) -> c_int;
    pub fn hwdec_plane(h: *const HwdecCtx, plane: c_int) -> *const u8;
    pub fn hwdec_yuv_to_rgba(
        width: c_int,
        height: c_int,
        p010: c_int,
        matrix: c_int,
        full_range: c_int,
        y: *const u8,
        y_stride: c_int,
        uv: *const u8,
        uv_stride: c_int,
        rgba: *mut u8,
        rgba_stride: c_int,
        err: *mut c_char,
        err_len: c_int,
    ) -> c_int;
}

//! Synchronous reader. Both decoding and recognition run on the caller's worker.
use super::*;
use snapcue_contracts::{Cancellation, Time};
#[cfg(not(no_hwdec))]
use std::ffi::c_void;

#[cfg(not(no_hwdec))]
unsafe extern "C" {
    fn sc_bitmap_open(path: *const c_char, dvd: c_int, ordinal: c_int) -> *mut c_void;
    fn sc_bitmap_next(
        ctx: *mut c_void,
        start: *mut i64,
        end: *mut i64,
        w: *mut c_int,
        h: *mut c_int,
        data: *mut *const u8,
    ) -> c_int;
    fn sc_bitmap_close(ctx: *mut c_void);
}

#[cfg(not(no_hwdec))]
struct Reader(NonNull<c_void>);
#[cfg(not(no_hwdec))]
impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: the private owner is built by sc_bitmap_open and never cloned.
        unsafe { sc_bitmap_close(self.0.as_ptr()) }
    }
}

pub struct Event<'a> {
    pub start: Time,
    pub end: Time,
    pub width: u32,
    pub height: u32,
    pub rgb: &'a [u8],
}

pub fn read(
    path: &Path,
    dvd: bool,
    ordinal: usize,
    cancel: &Cancellation,
    mut emit: impl FnMut(Event<'_>) -> snapcue_contracts::Result<()>,
) -> snapcue_contracts::Result<()> {
    #[cfg(no_hwdec)]
    {
        let _ = (path, dvd, ordinal, cancel, &mut emit);
        Err(snapcue_contracts::error(HwError::Unavailable))
    }
    #[cfg(not(no_hwdec))]
    {
        use snapcue_contracts::error;
        let invalid = || error(t!("No se pudo leer la pista de imágenes."));
        let path = CString::new(path.to_str().ok_or_else(invalid)?).map_err(error)?;
        let index = i32::try_from(ordinal).map_err(error)?;
        // SAFETY: path is a live C string. All outputs in next are initialized
        // and the input buffer is borrowed only until this callback returns.
        let reader = Reader(
            NonNull::new(unsafe { sc_bitmap_open(path.as_ptr(), dvd as i32, index) })
                .ok_or_else(invalid)?,
        );
        loop {
            cancel.check()?;
            let (mut start, mut end, mut w, mut h, mut data) = (0, 0, 0, 0, std::ptr::null());
            let rc = unsafe {
                sc_bitmap_next(
                    reader.0.as_ptr(),
                    &mut start,
                    &mut end,
                    &mut w,
                    &mut h,
                    &mut data,
                )
            };
            match rc {
                0 => return Ok(()),
                2 => continue,
                1 => {}
                _ => return Err(invalid()),
            }
            let size = w as i64 * h as i64;
            if w < 0 || h < 0 || size > 36_000_000 || (size != 0 && data.is_null()) {
                return Err(invalid());
            }
            let rgb = if size == 0 {
                &[][..]
            } else {
                // SAFETY: compose allocates exactly 3 * width * height bytes owned by reader.
                unsafe { std::slice::from_raw_parts(data, size as usize * 3) }
            };
            emit(Event {
                start: Time(start),
                end: Time(end),
                width: w as u32,
                height: h as u32,
                rgb,
            })?;
        }
    }
}

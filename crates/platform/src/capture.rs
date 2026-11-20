//! Desktop capture (GDI) into the `VideoFrame` contract.
//!
//! Captures the **entire virtual desktop** (all monitors combined)
//! as RGBA with `stride = width * 4`, ready for OCR or preview. The DIB
//! is requested top-down (negative height) so that row 0 is the
//! top row, matching video frames.

use searsub_contracts::{error, t, tf, Result, Time, VideoFrame};
use windows::Win32::{
    Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        HDC, HGDIOBJ, SRCCOPY,
    },
    UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    },
};

/// Captures all monitors as a single RGBA image.
pub fn capture_desktop() -> Result<VideoFrame> {
    let (x, y, width, height) = virtual_screen();
    if width <= 0 || height <= 0 {
        return Err(error(t!("captura: el escritorio virtual no tiene tamaño")));
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err(error(t!("captura: GetDC(NULL) falló")));
        }
        let captured = capture_screen(screen, x, y, width, height);
        ReleaseDC(None, screen);
        captured
    }
}

fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// Virtual desktop rectangle (all monitors) in physical pixels.
pub fn virtual_desktop() -> crate::monitors::Rect {
    let (x, y, width, height) = virtual_screen();
    crate::monitors::Rect {
        x,
        y,
        width,
        height,
    }
}

fn capture_screen(screen: HDC, x: i32, y: i32, width: i32, height: i32) -> Result<VideoFrame> {
    unsafe {
        let memory = CreateCompatibleDC(Some(screen));
        if memory.is_invalid() {
            return Err(error(t!("captura: CreateCompatibleDC falló")));
        }
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory);
            return Err(error(t!("captura: CreateCompatibleBitmap falló")));
        }

        let previous = SelectObject(memory, HGDIOBJ(bitmap.0));
        let blit = BitBlt(memory, 0, 0, width, height, Some(screen), x, y, SRCCOPY);

        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let lines = if blit.is_ok() {
            GetDIBits(
                memory,
                bitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr() as *mut core::ffi::c_void),
                &mut info,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        SelectObject(memory, previous);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);

        blit.map_err(|e| error(tf!("captura: BitBlt falló: {e}", e = e)))?;
        if lines <= 0 {
            return Err(error(t!("captura: GetDIBits no devolvió líneas")));
        }

        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2); // BGRA (DIB) → RGBA
            pixel[3] = 255; // the 32-bpp DIB has no real alpha
        }

        Ok(VideoFrame {
            number: 0,
            pts: Time(0),
            width: width as u32,
            height: height as u32,
            stride: width as usize * 4,
            rgba: pixels.into(),
        })
    }
}

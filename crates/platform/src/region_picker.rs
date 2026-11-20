//! Region picker over a desktop capture: a borderless topmost window that covers the whole virtual desktop at 1:1
//! (every monitor keeps its real size), dims the capture and lets the user drag a rectangle.
//!
//! It is a plain Win32 window with its own message loop on its own thread and GDI drawing, so it does not depend on
//! the GPU surface of the application window and its pixels are exactly those of the capture. The result is
//! delivered through a channel: `Some(rect)` is a region in pixels of the capture, `None` is a cancel (Esc or right
//! click).

#![allow(unsafe_op_in_unsafe_fn)]

use std::sync::mpsc::{channel, Receiver, Sender};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, InvalidateRect, ReleaseDC,
    SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CALCRECT,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC, HFONT, HGDIOBJ, LOGFONTW, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetWindowLongPtrW, LoadCursorW,
    PostQuitMessage, RegisterClassW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    CREATESTRUCTW, GWLP_USERDATA, HCURSOR, IDC_CROSS, MSG, SW_SHOW, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::monitors::Rect;

/// A region picker that is running on its own thread.
pub struct RegionPicker {
    result: Receiver<Option<Rect>>,
}

impl RegionPicker {
    /// Opens the picker over `desktop` (physical pixels of the virtual desktop) showing the capture `rgb`
    /// (`width` x `height`, 3 bytes per pixel, top row first). `hint` is the instruction line.
    pub fn start(rgb: Vec<u8>, width: u32, height: u32, desktop: Rect, hint: String) -> Self {
        let (sender, result) = channel();
        std::thread::spawn(move || {
            let failed = sender.clone();
            if run(rgb, width, height, desktop, hint, sender).is_none() {
                let _ = failed.send(None);
            }
        });
        Self { result }
    }

    /// `None` while the user is still choosing; `Some(None)` once cancelled and `Some(Some(rect))` once picked
    /// (the rectangle is in pixels of the capture).
    pub fn poll(&self) -> Option<Option<Rect>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            // The window thread ended without saying anything: the same as a cancel.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
        }
    }
}

/// Everything the window procedure needs; the window keeps a pointer to it for its whole life.
struct State {
    width: i32,
    height: i32,
    sender: Sender<Option<Rect>>,
    done: bool,
    /// The capture, as it is and dimmed.
    bright_dc: HDC,
    dim_dc: HDC,
    /// Back buffer: the picture is composed here and copied to the window in one go.
    back_dc: HDC,
    objects: Vec<HGDIOBJ>,
    font: HFONT,
    cursor: HCURSOR,
    hint: Vec<u16>,
    drag_from: Option<(i32, i32)>,
    drag_to: (i32, i32),
}

impl State {
    /// Normalised selection inside the window, if there is one.
    fn selection(&self) -> Option<RECT> {
        let (from_x, from_y) = self.drag_from?;
        let (to_x, to_y) = self.drag_to;
        let rect = RECT {
            left: from_x.min(to_x).clamp(0, self.width),
            top: from_y.min(to_y).clamp(0, self.height),
            right: from_x.max(to_x).clamp(0, self.width),
            bottom: from_y.max(to_y).clamp(0, self.height),
        };
        (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
    }

    fn finish(&mut self, window: HWND, result: Option<Rect>) {
        if self.done {
            return;
        }
        self.done = true;
        let _ = self.sender.send(result);
        unsafe {
            let _ = DestroyWindow(window);
        }
    }

    unsafe fn paint(&self, window: HWND) {
        let mut paint = PAINTSTRUCT::default();
        let target = BeginPaint(window, &mut paint);
        let _ = BitBlt(self.back_dc, 0, 0, self.width, self.height, Some(self.dim_dc), 0, 0, SRCCOPY);
        let previous_font = SelectObject(self.back_dc, HGDIOBJ(self.font.0));
        SetBkMode(self.back_dc, TRANSPARENT);
        if let Some(selection) = self.selection() {
            let (width, height) = (selection.right - selection.left, selection.bottom - selection.top);
            // The chosen area at full brightness.
            let _ = BitBlt(
                self.back_dc,
                selection.left,
                selection.top,
                width,
                height,
                Some(self.bright_dc),
                selection.left,
                selection.top,
                SRCCOPY,
            );
            let border = CreateSolidBrush(COLORREF(0x00FF_AE00));
            for side in [
                RECT { left: selection.left, top: selection.top, right: selection.right, bottom: selection.top + 2 },
                RECT { left: selection.left, top: selection.bottom - 2, right: selection.right, bottom: selection.bottom },
                RECT { left: selection.left, top: selection.top, right: selection.left + 2, bottom: selection.bottom },
                RECT { left: selection.right - 2, top: selection.top, right: selection.right, bottom: selection.bottom },
            ] {
                FillRect(self.back_dc, &side, border);
            }
            let _ = DeleteObject(HGDIOBJ(border.0));
            // Size label under the area (above it when it would fall off the screen).
            let mut label = RECT {
                left: selection.left,
                top: selection.bottom + 6,
                right: selection.left + 120,
                bottom: selection.bottom + 6 + 26,
            };
            if label.bottom > self.height {
                label = RECT { top: selection.top - 32, bottom: selection.top - 6, ..label };
            }
            if label.right > self.width {
                label = RECT { left: self.width - 120, right: self.width, ..label };
            }
            let backing = CreateSolidBrush(COLORREF(0x0000_0000));
            FillRect(self.back_dc, &label, backing);
            let _ = DeleteObject(HGDIOBJ(backing.0));
            SetTextColor(self.back_dc, COLORREF(0x00FF_FFFF));
            let mut text: Vec<u16> = format!("{width} \u{d7} {height}").encode_utf16().collect();
            DrawTextW(self.back_dc, &mut text, &mut label, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        if self.drag_from.is_none() {
            // Instruction line, before dragging.
            let mut hint = self.hint.clone();
            let mut bar = RECT { left: 0, top: 18, right: self.width, bottom: 18 + 34 };
            let mut measured = bar;
            DrawTextW(self.back_dc, &mut hint, &mut measured, DT_CALCRECT | DT_SINGLELINE);
            let text_width = measured.right - measured.left;
            bar.left = (self.width - text_width) / 2 - 16;
            bar.right = bar.left + text_width + 32;
            let backing = CreateSolidBrush(COLORREF(0x0000_0000));
            FillRect(self.back_dc, &bar, backing);
            let _ = DeleteObject(HGDIOBJ(backing.0));
            SetTextColor(self.back_dc, COLORREF(0x00D0_D0D0));
            DrawTextW(self.back_dc, &mut hint, &mut bar, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        SelectObject(self.back_dc, previous_font);
        let _ = BitBlt(target, 0, 0, self.width, self.height, Some(self.back_dc), 0, 0, SRCCOPY);
        let _ = EndPaint(window, &paint);
    }
}

impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.bright_dc);
            let _ = DeleteDC(self.dim_dc);
            let _ = DeleteDC(self.back_dc);
            for object in &self.objects {
                let _ = DeleteObject(*object);
            }
            let _ = DeleteObject(HGDIOBJ(self.font.0));
        }
    }
}

fn mouse_position(lparam: LPARAM) -> (i32, i32) {
    (
        (lparam.0 & 0xFFFF) as u16 as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
    )
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        return DefWindowProcW(window, message, wparam, lparam);
    }
    let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut State;
    if state.is_null() {
        return DefWindowProcW(window, message, wparam, lparam);
    }
    let state = &mut *state;
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            state.paint(window);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            SetCursor(Some(state.cursor));
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let position = mouse_position(lparam);
            state.drag_from = Some(position);
            state.drag_to = position;
            SetCapture(window);
            let _ = InvalidateRect(Some(window), None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if state.drag_from.is_some() {
                state.drag_to = mouse_position(lparam);
                let _ = InvalidateRect(Some(window), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.drag_from.is_some() {
                state.drag_to = mouse_position(lparam);
                let _ = ReleaseCapture();
                let selection = state.selection();
                state.drag_from = None;
                match selection {
                    // A click without a drag does not discard the capture: the picker stays open.
                    Some(rect) if rect.right - rect.left > 4 && rect.bottom - rect.top > 4 => state.finish(
                        window,
                        Some(Rect {
                            x: rect.left,
                            y: rect.top,
                            width: rect.right - rect.left,
                            height: rect.bottom - rect.top,
                        }),
                    ),
                    _ => {
                        let _ = InvalidateRect(Some(window), None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            state.finish(window, None);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE.0 as usize {
                state.finish(window, None);
            } else if wparam.0 == VK_RETURN.0 as usize {
                // Enter confirms the area being dragged, if it has any size.
                if let Some(rect) = state.selection() {
                    state.finish(
                        window,
                        Some(Rect {
                            x: rect.left,
                            y: rect.top,
                            width: rect.right - rect.left,
                            height: rect.bottom - rect.top,
                        }),
                    );
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

/// Builds the window and runs its message loop until it closes. `None` when the window could not be created.
fn run(
    rgb: Vec<u8>,
    width: u32,
    height: u32,
    desktop: Rect,
    hint: String,
    sender: Sender<Option<Rect>>,
) -> Option<()> {
    if width == 0 || height == 0 || rgb.len() < (width as usize) * (height as usize) * 3 {
        return None;
    }
    let (width, height) = (width as i32, height as i32);
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let bright = dib(screen, width, height, |source, target| {
            target.copy_from_slice(&[source[2], source[1], source[0], 0]);
        }, &rgb);
        let dim = dib(screen, width, height, |source, target| {
            let dimmed = |value: u8| (u16::from(value) * 45 / 100) as u8;
            target.copy_from_slice(&[dimmed(source[2]), dimmed(source[1]), dimmed(source[0]), 0]);
        }, &rgb);
        let back = CreateCompatibleBitmap(screen, width, height);
        let (Some(bright), Some(dim)) = (bright, dim) else {
            ReleaseDC(None, screen);
            return None;
        };
        if back.is_invalid() {
            ReleaseDC(None, screen);
            return None;
        }
        let make_dc = |bitmap: HBITMAP| {
            let dc = CreateCompatibleDC(Some(screen));
            SelectObject(dc, HGDIOBJ(bitmap.0));
            dc
        };
        let (bright_dc, dim_dc, back_dc) = (make_dc(bright), make_dc(dim), make_dc(back));
        ReleaseDC(None, screen);

        let instance = HINSTANCE::default();
        let class = w!("SnapCueRegionPicker");
        let cursor = LoadCursorW(None, IDC_CROSS).unwrap_or_default();
        // A second picker finds the class already registered: that is fine.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: cursor,
            lpszClassName: class,
            ..Default::default()
        });
        let mut state = Box::new(State {
            width,
            height,
            sender,
            done: false,
            bright_dc,
            dim_dc,
            back_dc,
            objects: vec![HGDIOBJ(bright.0), HGDIOBJ(dim.0), HGDIOBJ(back.0)],
            font: HFONT::default(),
            cursor,
            hint: hint.encode_utf16().collect(),
            drag_from: None,
            drag_to: (0, 0),
        });
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            PCWSTR::null(),
            WS_POPUP,
            desktop.x,
            desktop.y,
            desktop.width,
            desktop.height,
            None,
            None,
            Some(instance),
            Some(&*state as *const State as *const core::ffi::c_void),
        )
        .ok()?;
        // Text size follows the scale of the monitor the window opened on.
        let dpi = GetDpiForWindow(window).max(96) as i32;
        let mut face = LOGFONTW { lfHeight: -(16 * dpi / 96), lfWeight: 400, ..Default::default() };
        for (slot, unit) in face.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *slot = unit;
        }
        state.font = CreateFontIndirectW(&face);
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        let _ = SetFocus(Some(window));
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        drop(state);
    }
    Some(())
}

/// A top-down 32-bit bitmap filled from the RGB capture through `convert(rgb pixel, bgra pixel)`.
unsafe fn dib(
    screen: HDC,
    width: i32,
    height: i32,
    convert: impl Fn(&[u8], &mut [u8]),
    rgb: &[u8],
) -> Option<HBITMAP> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        return None;
    }
    let target = std::slice::from_raw_parts_mut(bits as *mut u8, width as usize * height as usize * 4);
    for (source, pixel) in rgb.chunks_exact(3).zip(target.chunks_exact_mut(4)) {
        convert(source, pixel);
    }
    Some(bitmap)
}

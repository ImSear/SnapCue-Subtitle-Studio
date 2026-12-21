//! Exact window placement around full screen on Windows.
//!
//! Leaving full screen through winit alone shows several rectangles in a row (full screen, the restored window, the
//! maximized one…): its style change runs before its placement, and anything that moved the window in between had
//! cleared the maximized state. Here the real placement (`GetWindowPlacement`, maximized or not, with the restored
//! rectangle) is read just before full screen is requested and written back, together with the normal window frame,
//! in one call just before full screen is left. winit's own restore that follows finds the window already there and
//! changes nothing, so the user sees full screen and then the final window.

/// What `GetWindowPlacement` returned before full screen (opaque outside Windows).
#[derive(Clone, Copy, Debug)]
#[cfg_attr(any(not(windows), test), allow(dead_code))]
pub(super) struct Placement {
    #[cfg(all(windows, not(test)))]
    raw: imp::WindowPlacement,
}

#[cfg(all(windows, not(test)))]
mod imp {
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub(super) struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub(super) struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub(super) struct WindowPlacement {
        pub length: u32,
        pub flags: u32,
        pub show_cmd: u32,
        pub min_position: Point,
        pub max_position: Point,
        pub normal_position: Rect,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        pub(super) fn GetWindowPlacement(hwnd: isize, placement: *mut WindowPlacement) -> i32;
        pub(super) fn SetWindowPlacement(hwnd: isize, placement: *const WindowPlacement) -> i32;
        pub(super) fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
        pub(super) fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
        pub(super) fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    }

    pub(super) const GWL_STYLE: i32 = -16;
    /// Caption, system menu, sizing frame and the minimize and maximize boxes: what winit removes for full screen.
    pub(super) const WS_OVERLAPPEDWINDOW: isize = 0x00CF_0000;
    pub(super) const SW_SHOWMINIMIZED: u32 = 2;
    pub(super) const SW_SHOWNORMAL: u32 = 1;
    pub(super) const SWP_NOSIZE: u32 = 0x0001;
    pub(super) const SWP_NOMOVE: u32 = 0x0002;
    pub(super) const SWP_NOZORDER: u32 = 0x0004;
    pub(super) const SWP_NOACTIVATE: u32 = 0x0010;
    pub(super) const SWP_FRAMECHANGED: u32 = 0x0020;
}

/// Reads the window's current placement (call it before asking for full screen).
#[cfg(all(windows, not(test)))]
pub(super) fn save() -> Option<Placement> {
    let hwnd = super::our_hwnd()?;
    let mut raw = imp::WindowPlacement {
        length: std::mem::size_of::<imp::WindowPlacement>() as u32,
        ..Default::default()
    };
    let ok = unsafe { imp::GetWindowPlacement(hwnd, &mut raw) } != 0;
    if !ok {
        return None;
    }
    // A minimized window never asks for full screen; if it somehow did, come back as a normal window.
    if raw.show_cmd == imp::SW_SHOWMINIMIZED {
        raw.show_cmd = imp::SW_SHOWNORMAL;
    }
    Some(Placement { raw })
}

/// Puts the frame back and writes the saved placement in one step (call it just before leaving full screen).
#[cfg(all(windows, not(test)))]
pub(super) fn restore(placement: Placement) -> bool {
    let Some(hwnd) = super::our_hwnd() else {
        return false;
    };
    unsafe {
        let style = imp::GetWindowLongPtrW(hwnd, imp::GWL_STYLE);
        imp::SetWindowLongPtrW(hwnd, imp::GWL_STYLE, style | imp::WS_OVERLAPPEDWINDOW);
        let ok = imp::SetWindowPlacement(hwnd, &placement.raw) != 0;
        // The frame is measured again without moving the window (the placement already put it in its place).
        imp::SetWindowPos(
            hwnd,
            0,
            0,
            0,
            0,
            0,
            imp::SWP_NOMOVE | imp::SWP_NOSIZE | imp::SWP_NOZORDER | imp::SWP_NOACTIVATE | imp::SWP_FRAMECHANGED,
        );
        ok
    }
}

#[cfg(any(not(windows), test))]
pub(super) fn save() -> Option<Placement> {
    None
}

#[cfg(any(not(windows), test))]
pub(super) fn restore(_placement: Placement) -> bool {
    false
}

//! Monitors and mixed DPI: real enumeration (physical rectangle + effective
//! DPI per monitor) and physical↔logical coordinate conversion.
//!
//! Windows places monitors in a **physical** coordinate space when
//! the process is DPI-aware; each monitor may have its own scale factor
//! (96 = 100 %, 144 = 150 %…). This module exposes enumeration and the
//! per-monitor conversions, which is what is needed to map a point of the
//! virtual desktop (a GDI capture, a user selection) to the UI's
//! logical coordinates and back.
//!
//! The round-trip conversion can deviate by at most 1 pixel (integer
//! rounding in each direction), the same as Windows does when scaling.

use searsub_contracts::{error, t, tf, Result};
use windows::core::BOOL;
use windows::Win32::{
    Foundation::{LPARAM, RECT, TRUE},
    Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW},
    UI::HiDpi::{
        GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        MDT_EFFECTIVE_DPI,
    },
    UI::WindowsAndMessaging::MONITORINFOF_PRIMARY,
};

/// Rectangle in physical pixels of the virtual desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub fn contains(&self, point: Point) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }
}

/// Point on the virtual desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// Real monitor with its physical rectangle and effective DPI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    /// Device name (`\\.\DISPLAY1`).
    pub device: String,
    /// Rectangle in physical pixels of the virtual desktop.
    pub physical: Rect,
    /// Effective DPI of the monitor (96 = 100 %).
    pub dpi: u32,
    /// Whether this is the primary monitor.
    pub primary: bool,
}

impl MonitorInfo {
    /// Scale factor of the monitor (1.0 = 100 %).
    pub fn scale(&self) -> f64 {
        self.dpi as f64 / 96.0
    }

    /// Physical point (virtual desktop) → logical **relative to the monitor**.
    pub fn physical_to_logical(&self, point: Point) -> Point {
        let dpi = self.dpi.max(1) as i32;
        Point {
            x: (point.x - self.physical.x) * 96 / dpi,
            y: (point.y - self.physical.y) * 96 / dpi,
        }
    }

    /// Logical point relative to the monitor → physical point of the virtual desktop.
    pub fn logical_to_physical(&self, point: Point) -> Point {
        let dpi = self.dpi.max(1) as i32;
        Point {
            x: self.physical.x + point.x * dpi / 96,
            y: self.physical.y + point.y * dpi / 96,
        }
    }
}

/// Real enumeration of monitors with effective DPI.
///
/// Tries to set the process DPI awareness to *per-monitor v2* so that
/// coordinates are real physical values (the GUI already sets it via winit; if it
/// was already set, the attempt fails and is ignored). If `GetDpiForMonitor` is not
/// available for a monitor, 96 (100 %) is assumed.
pub fn monitors() -> Result<Vec<MonitorInfo>> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let mut collected: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let ok = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor),
            LPARAM(&mut collected as *mut Vec<MonitorInfo> as isize),
        );
        if !ok.as_bool() {
            return Err(error(t!("monitores: EnumDisplayMonitors falló")));
        }
    }
    if collected.is_empty() {
        return Err(error(t!("monitores: no se encontró ningún monitor")));
    }
    collected.sort_by_key(|monitor| (monitor.physical.x, monitor.physical.y));
    Ok(collected)
}

unsafe extern "system" fn enum_monitor(
    handle: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    unsafe {
        let collected = &mut *(data.0 as *mut Vec<MonitorInfo>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(handle, &mut info.monitorInfo).as_bool() {
            let rect = info.monitorInfo.rcMonitor;
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            if GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err() {
                dpi_x = 96;
            }
            let end = info
                .szDevice
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(info.szDevice.len());
            collected.push(MonitorInfo {
                device: String::from_utf16_lossy(&info.szDevice[..end]),
                physical: Rect {
                    x: rect.left,
                    y: rect.top,
                    width: rect.right - rect.left,
                    height: rect.bottom - rect.top,
                },
                dpi: dpi_x.max(96),
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        TRUE
    }
}

/// Union of the monitors: the complete virtual desktop.
pub fn union(monitors: &[MonitorInfo]) -> Option<Rect> {
    let first = monitors.first()?;
    let mut rect = first.physical;
    for monitor in &monitors[1..] {
        let left = rect.x.min(monitor.physical.x);
        let top = rect.y.min(monitor.physical.y);
        let right = rect.right().max(monitor.physical.right());
        let bottom = rect.bottom().max(monitor.physical.bottom());
        rect = Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        };
    }
    Some(rect)
}

/// Index of the monitor containing the physical point (the first if the
/// monitors overlap).
pub fn monitor_at(monitors: &[MonitorInfo], point: Point) -> Option<usize> {
    monitors.iter().position(|monitor| monitor.physical.contains(point))
}

/// Physical point of the virtual desktop → monitor + relative logical point.
pub fn physical_to_logical(monitors: &[MonitorInfo], point: Point) -> Result<(usize, Point)> {
    let index = monitor_at(monitors, point)
        .ok_or_else(|| error(tf!("monitores: ({x}, {y}) fuera del escritorio", x = point.x, y = point.y)))?;
    Ok((index, monitors[index].physical_to_logical(point)))
}

/// Monitor + relative logical point → physical point of the virtual desktop.
pub fn logical_to_physical(monitors: &[MonitorInfo], index: usize, point: Point) -> Result<Point> {
    let monitor = monitors
        .get(index)
        .ok_or_else(|| error(tf!("monitores: índice {index} fuera de rango", index = index)))?;
    Ok(monitor.logical_to_physical(point))
}


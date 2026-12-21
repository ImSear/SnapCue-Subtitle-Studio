//! Region selector over a capture of the desktop.
//!
//! A borderless window covers the whole virtual desktop at 1:1 (every monitor keeps its real size, as in a screenshot
//! tool), shows the capture dimmed and lets the user drag a rectangle; the resulting crop is delivered to the SearOCR
//! panel. The window itself lives in `snapcue_platform::region_picker` (plain Win32 and GDI, on its own thread).
//!
//! With mixed DPI, the crop is done in **physical** pixels (those of the capture)
//! and the label of the result is computed with the real monitors
//! (`snapcue_platform::monitors`): monitor, scale and logical size of the
//! region, which is what the user sees on screen.

use crate::{t, tf};
use eframe::egui;
use snapcue_ai::ppocr::ColorImage;
use snapcue_platform::monitors::{self, MonitorInfo, Rect};
use snapcue_platform::region_picker::RegionPicker;

/// Result of polling the selector.
pub enum PickAction {
    /// The user is still choosing.
    None,
    /// The user cancelled with Esc or right click.
    Cancel,
    /// Confirmed region (crop already extracted) with its readable label.
    Picked { image: ColorImage, label: String },
}

/// State of the region selector.
pub struct ScreenPicker {
    image: ColorImage,
    hint: String,
    /// Real monitors and physical origin of the capture (mixed DPI).
    monitors: Vec<MonitorInfo>,
    desktop: Rect,
    /// The overlay window, once opened.
    window: Option<RegionPicker>,
}

impl ScreenPicker {
    /// Creates the selector for a desktop capture (already in RGB).
    pub fn new(image: ColorImage) -> Self {
        let monitors = monitors::monitors().unwrap_or_default();
        let desktop = snapcue_platform::capture::virtual_desktop();
        let hint = tf!(
            "Arrastre para seleccionar la región que se enviará al OCR · captura {width}x{height} px · {layout} · Esc cancela",
            width = image.width,
            height = image.height,
            layout = monitor_layout(&monitors)
        );
        Self { image, hint, monitors, desktop, window: None }
    }

    /// Opens the overlay window the first time and polls it afterwards.
    pub fn ui(&mut self, ctx: &egui::Context) -> PickAction {
        let image = &self.image;
        let (desktop, hint) = (self.desktop, &self.hint);
        let window = self
            .window
            .get_or_insert_with(|| RegionPicker::start(image.rgb.clone(), image.width, image.height, desktop, hint.clone()));
        match window.poll() {
            None => {
                // The window thread cannot wake the application: look again shortly.
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                PickAction::None
            }
            Some(None) => PickAction::Cancel,
            Some(Some(region)) => {
                let (x, y) = (region.x.max(0) as u32, region.y.max(0) as u32);
                let (width, height) = (region.width.max(1) as u32, region.height.max(1) as u32);
                PickAction::Picked {
                    image: crop(&self.image, x, y, width, height),
                    label: region_label(&self.monitors, self.desktop, x, y, width, height),
                }
            }
        }
    }
}

/// Readable summary of the desktop: how many monitors and with which scales.
fn monitor_layout(monitors: &[MonitorInfo]) -> String {
    if monitors.is_empty() {
        return t!("monitores no disponibles").to_owned();
    }
    let names = monitors
        .iter()
        .map(|monitor| {
            format!(
                "{} {}x{} @{:.0} %{}",
                monitor
                    .device
                    .rsplit('\\')
                    .next()
                    .unwrap_or(&monitor.device),
                monitor.physical.width,
                monitor.physical.height,
                monitor.scale() * 100.0,
                if monitor.primary { t!(" (principal)") } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    if monitors.len() == 1 {
        tf!("{count} monitor: {names}", count = monitors.len(), names = names)
    } else {
        tf!("{count} monitores: {names}", count = monitors.len(), names = names)
    }
}

/// Label of the crop with the real monitor and scale (mixed DPI).
///
/// `x`/`y`/`width`/`height` are in physical pixels of the capture, which starts
/// at the origin of the virtual desktop.
fn region_label(
    monitors: &[MonitorInfo],
    desktop: Rect,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> String {
    let physical = snapcue_platform::Point {
        x: desktop.x + x as i32,
        y: desktop.y + y as i32,
    };
    match monitors::physical_to_logical(monitors, physical) {
        Ok((index, _)) => {
            let monitor = &monitors[index];
            let scale = (monitor.scale() * 100.0).round() as u32;
            let logical_width = (width as f64 * 96.0 / monitor.dpi as f64).round() as u32;
            let logical_height = (height as f64 * 96.0 / monitor.dpi as f64).round() as u32;
            format!(
                "pantalla {screen} ({scale} %) · {width}x{height} px · {logical_width}x{logical_height} lógicos",
                screen = index + 1,
                scale = scale,
                width = width,
                height = height,
                logical_width = logical_width,
                logical_height = logical_height
            )
        }
        Err(_) => tf!("captura de pantalla · {width}x{height} px", width = width, height = height),
    }
}

/// Extracts an RGB crop (with defensive adjustment of the borders).
fn crop(image: &ColorImage, x: u32, y: u32, width: u32, height: u32) -> ColorImage {
    let x = x.min(image.width.saturating_sub(1));
    let y = y.min(image.height.saturating_sub(1));
    let width = width.min(image.width - x).max(1);
    let height = height.min(image.height - y).max(1);
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for row in y..y + height {
        let start = ((row * image.width + x) * 3) as usize;
        rgb.extend_from_slice(&image.rgb[start..start + (width * 3) as usize]);
    }
    ColorImage::from_rgb8(width, height, rgb).expect("crop with a valid size")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ColorImage {
        // 4x2 with consecutive values to identify each row.
        let rgb: Vec<u8> = (0..24).collect();
        ColorImage::from_rgb8(4, 2, rgb).expect("imagen de prueba")
    }

    #[test]
    fn crop_extracts_requested_region() {
        let cut = crop(&sample(), 1, 1, 2, 1);
        assert_eq!((cut.width, cut.height), (2, 1));
        assert_eq!(cut.rgb, vec![15, 16, 17, 18, 19, 20]);
    }

    #[test]
    fn crop_clamps_to_image_bounds() {
        let cut = crop(&sample(), 3, 1, 10, 10);
        assert_eq!((cut.width, cut.height), (1, 1));
        assert_eq!(cut.rgb, vec![21, 22, 23]);
    }

    fn mixed_monitors() -> Vec<MonitorInfo> {
        vec![
            MonitorInfo {
                device: "\\\\.\\DISPLAY1".to_owned(),
                physical: Rect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                dpi: 96,
                primary: true,
            },
            MonitorInfo {
                device: "\\\\.\\DISPLAY2".to_owned(),
                physical: Rect {
                    x: 1920,
                    y: 0,
                    width: 2560,
                    height: 1440,
                },
                dpi: 144,
                primary: false,
            },
        ]
    }

    #[test]
    fn layout_lists_monitors_with_scale() {
        let layout = monitor_layout(&mixed_monitors());
        assert_eq!(
            layout,
            "2 monitores: DISPLAY1 1920x1080 @100 % (principal), DISPLAY2 2560x1440 @150 %"
        );
        assert_eq!(monitor_layout(&[]), "monitores no disponibles");
        assert_eq!(
            monitor_layout(&mixed_monitors()[..1]),
            "1 monitor: DISPLAY1 1920x1080 @100 % (principal)"
        );
    }

    #[test]
    fn region_label_reports_monitor_and_scale() {
        let monitors = mixed_monitors();
        let desktop = Rect {
            x: 0,
            y: 0,
            width: 4480,
            height: 1440,
        };
        // Crop on the monitor at 100 %.
        assert_eq!(
            region_label(&monitors, desktop, 640, 360, 800, 450),
            "pantalla 1 (100 %) · 800x450 px · 800x450 lógicos"
        );
        // Crop on the monitor at 150 %: 900x600 physical -> 600x400 logical.
        assert_eq!(
            region_label(&monitors, desktop, 1920 + 300, 100, 900, 600),
            "pantalla 2 (150 %) · 900x600 px · 600x400 lógicos"
        );
        // Virtual desktop with a negative origin (monitor on the left).
        let left = vec![MonitorInfo {
            device: "\\\\.\\DISPLAY2".to_owned(),
            physical: Rect {
                x: -1080,
                y: 0,
                width: 1080,
                height: 1920,
            },
            dpi: 96,
            primary: false,
        }];
        let desktop = Rect {
            x: -1080,
            y: 0,
            width: 4480,
            height: 1440,
        };
        assert_eq!(
            region_label(&left, desktop, 100, 100, 100, 100),
            "pantalla 1 (100 %) · 100x100 px · 100x100 lógicos"
        );
        // No monitors available: fallback label.
        assert_eq!(
            region_label(&[], desktop, 0, 0, 100, 50),
            "captura de pantalla · 100x50 px"
        );
    }
}

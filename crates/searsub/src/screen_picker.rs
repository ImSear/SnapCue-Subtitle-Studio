//! Region selector over a capture of the desktop.
//!
//! A borderless window covers the whole virtual desktop at 1:1 (every monitor keeps its real size, as in a screenshot
//! tool), shows the capture dimmed and lets the user drag a rectangle; the resulting crop is delivered to the SearOCR
//! panel. The window itself lives in `searsub_platform::region_picker` (plain Win32 and GDI, on its own thread).
//!
//! With mixed DPI, the crop is done in **physical** pixels (those of the capture)
//! and the label of the result is computed with the real monitors
//! (`searsub_platform::monitors`): monitor, scale and logical size of the
//! region, which is what the user sees on screen.

use crate::{t, tf};
use eframe::egui;
use searsub_ai::ppocr::ColorImage;
use searsub_platform::monitors::{self, MonitorInfo, Rect};
use searsub_platform::region_picker::RegionPicker;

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
        let desktop = searsub_platform::capture::virtual_desktop();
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
    let physical = searsub_platform::Point {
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


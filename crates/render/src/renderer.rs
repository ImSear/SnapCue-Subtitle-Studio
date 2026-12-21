//! Subtitle renderer with libass (loaded at runtime) + alpha blending
//! over RGBA, following the usual libass usage:
//! `ass_set_fonts(renderer, NULL, "Sans", AUTODETECT, NULL, update=true)`,
//! `ass_set_font_scale(renderer, 1.0)`, `ass_set_frame_size` = frame size,
//! `ass_set_storage_size` = native video size (by default, the frame size),
//! `ass_render_frame(ms)`.
//!
//! The blending replicates `LibassSubtitlesProvider::DrawSubtitles`: for each
//! `ASS_Image`, `k = src * (255 - alpha) / 255` and
//! `dst = (k * color + (255 - k) * dst) / 255`. With BGRA the alpha is set to 0;
//! here RGBA is written and the frame's original alpha is kept.

use crate::ffi::{
    adjacent_fontconfig_conf, discover_libass, version_string, LibassApi, ASS_Image,
    ASS_FONTPROVIDER_AUTODETECT, ASS_FONTPROVIDER_CORETEXT, ASS_FONTPROVIDER_DIRECTWRITE,
    ASS_FONTPROVIDER_FONTCONFIG,
};
use snapcue_contracts::{error, t, tf, Overlay, OverlayImage, Result, SubtitleRenderer, Time, VideoFrame};
use std::{
    ffi::{c_char, c_int, CString},
    path::{Path, PathBuf},
    sync::Arc,
};

/// Font provider of libass (`ass_types.h`).
/// `Auto` delegates to libass (AUTODETECT) with `config = NULL`, as the
/// usual libass usage does: in this MSYS2 bundle it resolves to DirectWrite (with GDI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontProvider {
    Auto,
    CoreText,
    Fontconfig,
    DirectWrite,
}
impl FontProvider {
    fn raw(self) -> i32 {
        match self {
            Self::Auto => ASS_FONTPROVIDER_AUTODETECT,
            Self::CoreText => ASS_FONTPROVIDER_CORETEXT,
            Self::Fontconfig => ASS_FONTPROVIDER_FONTCONFIG,
            Self::DirectWrite => ASS_FONTPROVIDER_DIRECTWRITE,
        }
    }
}

/// Initialization options of the renderer. The default values replicate
/// those of libass (font "Sans", scale 1.0, `update_font_cache=true`).
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub default_font: String,
    pub provider: FontProvider,
    /// Font directory for the fontconfig provider (passed to libass).
    pub fonts_dir: Option<PathBuf>,
    /// fontconfig's `fonts.conf`. If it is `None` and the provider is `Fontconfig`,
    /// it is auto-detected next to the DLL (`../etc/fonts/fonts.conf` of the bundle).
    pub fontconfig_conf: Option<PathBuf>,
    pub update_font_cache: bool,
}
impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            default_font: "Sans".into(),
            provider: FontProvider::Auto,
            fonts_dir: None,
            fontconfig_conf: None,
            update_font_cache: true,
        }
    }
}

pub struct LibassRenderer {
    api: LibassApi,
    library: *mut crate::ffi::ASS_Library,
    renderer: *mut crate::ffi::ASS_Renderer,
    track: *mut crate::ffi::ASS_Track,
    track_text: Option<String>,
    /// CStrings that libass may retain: they must live as long as the renderer.
    _font_strings: Vec<CString>,
    provider: FontProvider,
    /// Storage size (native video size); `None` = the frame's.
    storage: Option<(u32, u32)>,
    /// Size of the last layer requested with `render_overlay` (to know whether "no change" still holds).
    last_overlay_size: Option<(u32, u32)>,
}
// libass is not shareable between threads, but the renderer owns all of its state
// exclusively and can be moved between threads (`SubtitleRenderer: Send`).
unsafe impl Send for LibassRenderer {}

impl LibassRenderer {
    /// Loads libass via `discover_libass()` with default options.
    pub fn new() -> Result<Self> {
        let path = discover_libass().ok_or_else(|| {
            error(
                "libass no encontrado: defina SNAPCUE_LIBASS_DLL o coloque \
                 runtime/downloads/libass-0.17.5-ucrt64/x64/libass-9.dll",
            )
        })?;
        Self::with_dll_and_options(&path, RenderOptions::default())
    }

    pub fn with_dll(path: &Path) -> Result<Self> {
        Self::with_dll_and_options(path, RenderOptions::default())
    }

    pub fn with_options(options: RenderOptions) -> Result<Self> {
        let path = discover_libass().ok_or_else(|| {
            error(
                "libass no encontrado: defina SNAPCUE_LIBASS_DLL o coloque \
                 runtime/downloads/libass-0.17.5-ucrt64/x64/libass-9.dll",
            )
        })?;
        Self::with_dll_and_options(&path, options)
    }

    pub fn with_dll_and_options(path: &Path, mut options: RenderOptions) -> Result<Self> {
        let api = LibassApi::load(path)?;
        // The usual libass usage calls `ass_set_fonts(..., AUTODETECT, NULL, ...)`:
        // it does not pass a fonts.conf. With AUTODETECT + config, libass may force
        // fontconfig; with NULL it picks its best provider (here: DirectWrite with
        // GDI). The bundle's conf is only auto-detected if the user explicitly
        // requested the Fontconfig provider.
        if options.fontconfig_conf.is_none() && options.provider == FontProvider::Fontconfig {
            options.fontconfig_conf = adjacent_fontconfig_conf(path);
        }
        let mut font_strings = Vec::new();
        let c_default = cstring(&options.default_font, &t!("fuente por defecto"))?;
        let c_fonts_dir = match &options.fonts_dir {
            Some(dir) => Some(cstring(&dir.to_string_lossy(), &t!("directorio de fuentes"))?),
            None => None,
        };
        let c_conf = match &options.fontconfig_conf {
            Some(conf) => Some(cstring(&conf.to_string_lossy(), "fonts.conf")?),
            None => None,
        };
        let default_ptr = c_default.as_ptr();
        let dir_ptr = c_fonts_dir.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        let conf_ptr = c_conf.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        font_strings.push(c_default);
        if let Some(c) = c_fonts_dir {
            font_strings.push(c);
        }
        if let Some(c) = c_conf {
            font_strings.push(c);
        }

        unsafe {
            let library = (api.library_init)();
            if library.is_null() {
                return Err(error(t!("libass: ass_library_init devolvió NULL")));
            }
            let renderer = (api.renderer_init)(library);
            if renderer.is_null() {
                (api.library_done)(library);
                return Err(error(t!("libass: ass_renderer_init devolvió NULL")));
            }
            (api.set_font_scale)(renderer, 1.0);
            (api.set_fonts)(
                renderer,
                dir_ptr,
                default_ptr,
                options.provider.raw(),
                conf_ptr,
                options.update_font_cache as i32,
            );
            Ok(Self {
                api,
                library,
                renderer,
                track: std::ptr::null_mut(),
                track_text: None,
                _font_strings: font_strings,
                provider: options.provider,
                storage: None,
                last_overlay_size: None,
            })
        }
    }

    /// Loaded libass version, e.g. "0.17.5".
    pub fn library_version(&self) -> String {
        version_string(self.api.version)
    }

    pub fn provider(&self) -> FontProvider {
        self.provider
    }

    fn ensure_track(&mut self, ass: &str) -> Result<()> {
        if !self.track.is_null() && self.track_text.as_deref() == Some(ass) {
            return Ok(());
        }
        unsafe {
            if !self.track.is_null() {
                (self.api.free_track)(self.track);
                self.track = std::ptr::null_mut();
            }
            self.track_text = None;
            let mut bytes = ass.as_bytes().to_vec();
            let track = (self.api.read_memory)(
                self.library,
                bytes.as_mut_ptr() as *mut c_char,
                bytes.len(),
                std::ptr::null(),
            );
            if track.is_null() {
                return Err(error(t!("libass no pudo cargar el ASS (ass_read_memory NULL)")));
            }
            self.track = track;
            self.track_text = Some(ass.to_owned());
            Ok(())
        }
    }
}

impl SubtitleRenderer for LibassRenderer {
    fn set_storage_size(&mut self, width: u32, height: u32) {
        self.storage = (width > 0 && height > 0).then_some((width, height));
    }

    fn render_overlay(&mut self, width: u32, height: u32, ass: &str, time: Time) -> Result<Overlay> {
        if width == 0 || height == 0 || width > i16::MAX as u32 || height > i16::MAX as u32 {
            return Err(error(t!("Dimensiones de fotograma fuera de rango")));
        }
        if ass.trim().is_empty() {
            return Ok(Overlay::Empty);
        }
        // A new script invalidates the previous layer even if libass sees no "change".
        if self.track.is_null() || self.track_text.as_deref() != Some(ass) {
            self.last_overlay_size = None;
        }
        self.ensure_track(ass)?;
        let (storage_w, storage_h) = self.storage.unwrap_or((width, height));
        unsafe {
            (self.api.set_frame_size)(self.renderer, width as i32, height as i32);
            (self.api.set_storage_size)(self.renderer, storage_w as i32, storage_h as i32);
            let mut change: c_int = 2;
            let images = (self.api.render_frame)(self.renderer, self.track, time_ms(time), &mut change);
            if images.is_null() {
                self.last_overlay_size = Some((width, height));
                return Ok(Overlay::Empty);
            }
            // libass says the image did not change: this is only valid if the previous one was requested with this same size.
            if change == 0 && self.last_overlay_size == Some((width, height)) {
                return Ok(Overlay::Unchanged);
            }
            self.last_overlay_size = Some((width, height));
            Ok(compose_overlay(width, height, images))
        }
    }

    fn render(&mut self, frame: &VideoFrame, ass: &str, time: Time) -> Result<VideoFrame> {
        self.render_owned(frame.clone(), ass, time)
    }

    fn render_owned(&mut self, mut frame: VideoFrame, ass: &str, time: Time) -> Result<VideoFrame> {
        // This render consumes libass's "change": the next layer cannot trust the previous one.
        self.last_overlay_size = None;
        let width = frame.width as usize;
        let height = frame.height as usize;
        if width == 0 || height == 0 || frame.width > i16::MAX as u32 || frame.height > i16::MAX as u32
        {
            return Err(error(t!("Dimensiones de fotograma fuera de rango")));
        }
        if frame.stride != width * 4 {
            return Err(error(tf!(
                "Se esperaba stride = width*4 ({expected}), se recibió {actual}",
                expected = width * 4,
                actual = frame.stride
            )));
        }
        if frame.rgba.len() < frame.stride * height {
            return Err(error(t!("El buffer RGBA es menor que stride*alto")));
        }
        if ass.trim().is_empty() {
            // Without an ASS document there is nothing to paint, and `ass_read_memory("")`
            // returns NULL (it would fail). The frame is returned intact.
            return Ok(frame);
        }
        self.ensure_track(ass)?;
        // The drawing size (frame) is the frame's own size, which may be reduced by the preview.
        // The storage is the native video size when it is known: with
        // `ScaledBorderAndShadow: no` libass sizes borders and shadows relative to it, and
        // matching it to the reduced frame thickened the outline (see `set_storage_size`).
        let (storage_w, storage_h) = self.storage.unwrap_or((frame.width, frame.height));
        unsafe {
            (self.api.set_frame_size)(self.renderer, frame.width as i32, frame.height as i32);
            (self.api.set_storage_size)(self.renderer, storage_w as i32, storage_h as i32);
            let images = (self.api.render_frame)(
                self.renderer,
                self.track,
                time_ms(time),
                std::ptr::null_mut(),
            );
            if images.is_null() {
                // No active subtitle at this instant: the frame comes out the same as it went in and
                // shares its buffer, without copying it.
                return Ok(frame);
            }
            // A paused preview or an OCR job may still share the original. Only those
            // cases need a copy. The blending math and libass timing are identical.
            blend_images(Arc::make_mut(&mut frame.rgba), width, height, images);
            Ok(frame)
        }
    }
}

impl Drop for LibassRenderer {
    fn drop(&mut self) {
        unsafe {
            if !self.track.is_null() {
                (self.api.free_track)(self.track);
                self.track = std::ptr::null_mut();
            }
            if !self.renderer.is_null() {
                (self.api.renderer_done)(self.renderer);
                self.renderer = std::ptr::null_mut();
            }
            if !self.library.is_null() {
                (self.api.library_done)(self.library);
                self.library = std::ptr::null_mut();
            }
        }
    }
}

/// Time in milliseconds rounded down: `floor(time * 1000 + 1e-6)`
/// (we already start from integer µs here).
pub(crate) fn time_ms(time: Time) -> i64 {
    time.0.div_euclid(1000)
}

fn cstring(value: &str, what: &str) -> Result<CString> {
    CString::new(value).map_err(|_| error(tf!("{what} contiene un byte NUL", what = what)))
}

/// Safe view of an `ASS_Image` for the tests and the blending.
pub(crate) struct ImageView<'a> {
    pub w: i32,
    pub h: i32,
    pub stride: usize,
    pub bitmap: &'a [u8],
    pub color_r: u32,
    pub color_g: u32,
    pub color_b: u32,
    /// Opacity already inverted (255 = opaque): `255 - alpha` from libass.
    pub opacity: u32,
    pub dst_x: i32,
    pub dst_y: i32,
}

/// Converts a raw `ASS_Image` into a view; `None` if it is degenerate.
unsafe fn image_view<'a>(image: *const ASS_Image) -> Option<ImageView<'a>> {
    let img = unsafe { &*image };
    if img.bitmap.is_null() || img.w <= 0 || img.h <= 0 || img.stride < img.w {
        return None;
    }
    let stride = img.stride as usize;
    let len = stride.checked_mul(img.h as usize)?;
    let bitmap = unsafe { std::slice::from_raw_parts(img.bitmap, len) };
    Some(ImageView {
        w: img.w,
        h: img.h,
        stride,
        bitmap,
        color_r: (img.color >> 24) & 0xFF,
        color_g: (img.color >> 16) & 0xFF,
        color_b: (img.color >> 8) & 0xFF,
        opacity: 255 - (img.color & 0xFF),
        dst_x: img.dst_x,
        dst_y: img.dst_y,
    })
}

/// Composites all libass images into a single premultiplied RGBA box (the minimum that contains them).
unsafe fn compose_overlay(frame_w: u32, frame_h: u32, head: *mut ASS_Image) -> Overlay {
    // Pass 1: box containing all the visible images.
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    let mut views: Vec<ImageView<'_>> = Vec::new();
    let mut image = head;
    let mut guard = 0usize;
    while !image.is_null() && guard < 100_000 {
        if let Some(view) = unsafe { image_view(image) } {
            if view.opacity > 0 {
                x0 = x0.min(view.dst_x.max(0));
                y0 = y0.min(view.dst_y.max(0));
                x1 = x1.max((view.dst_x + view.w).min(frame_w as i32));
                y1 = y1.max((view.dst_y + view.h).min(frame_h as i32));
                views.push(view);
            }
        }
        image = unsafe { (*image).next };
        guard += 1;
    }
    if x1 <= x0 || y1 <= y0 {
        return Overlay::Empty;
    }
    let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut rgba = vec![0u8; w * h * 4];
    for view in &views {
        for row in 0..view.h as usize {
            let y = view.dst_y + row as i32;
            if y < y0 || y >= y1 {
                continue;
            }
            let src_row = &view.bitmap[row * view.stride..row * view.stride + view.w as usize];
            for (col, &src) in src_row.iter().enumerate() {
                if src == 0 {
                    continue;
                }
                let x = view.dst_x + col as i32;
                if x < x0 || x >= x1 {
                    continue;
                }
                // Sample alpha and "over" onto the accumulated (premultiplied) value.
                let a = src as u32 * view.opacity / 255;
                let inv = 255 - a;
                let i = ((y - y0) as usize * w + (x - x0) as usize) * 4;
                for (lane, c) in [view.color_r, view.color_g, view.color_b].into_iter().enumerate() {
                    rgba[i + lane] = ((c * a + rgba[i + lane] as u32 * inv) / 255) as u8;
                }
                rgba[i + 3] = (a + rgba[i + 3] as u32 * inv / 255) as u8;
            }
        }
    }
    Overlay::Image(OverlayImage {
        x: x0,
        y: y0,
        width: w as u32,
        height: h as u32,
        rgba: Arc::from(rgba),
        frame_width: frame_w,
        frame_height: frame_h,
    })
}

/// Walks the linked list and blends each image. Hard limit against
/// corrupted lists (real libass never gets close).
unsafe fn blend_images(dst: &mut [u8], width: usize, height: usize, head: *mut ASS_Image) {
    let mut image: *mut ASS_Image = head;
    let mut guard = 0usize;
    while !image.is_null() && guard < 100_000 {
        if let Some(view) = unsafe { image_view(image) } {
            blend_image(dst, width, height, &view);
        }
        image = unsafe { (*image).next };
        guard += 1;
    }
}

/// Blends an alpha mask over RGBA. Returns `true` if any pixel changed.
/// Blends per pixel in RGBA order.
pub(crate) fn blend_image(
    dst: &mut [u8],
    width: usize,
    height: usize,
    img: &ImageView<'_>,
) -> bool {
    if img.w <= 0 || img.h <= 0 || img.opacity == 0 {
        return false;
    }
    let color = [img.color_r, img.color_g, img.color_b];
    let mut touched = false;
    for row in 0..img.h as usize {
        let y = img.dst_y + row as i32;
        if y < 0 || y as usize >= height {
            continue;
        }
        let src_row = &img.bitmap[row * img.stride..row * img.stride + img.w as usize];
        for (col, &src) in src_row.iter().enumerate() {
            if src == 0 {
                continue;
            }
            let x = img.dst_x + col as i32;
            if x < 0 || x as usize >= width {
                continue;
            }
            let k = src as u32 * img.opacity / 255;
            let ck = 255 - k;
            let i = (y as usize * width + x as usize) * 4;
            for (lane, &c) in color.iter().enumerate() {
                let value = ((k * c + ck * dst[i + lane] as u32) / 255) as u8;
                if dst[i + lane] != value {
                    dst[i + lane] = value;
                    touched = true;
                }
            }
        }
    }
    touched
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view<'a>(w: i32, h: i32, stride: usize, bitmap: &'a [u8], opacity: u32) -> ImageView<'a> {
        ImageView {
            w,
            h,
            stride,
            bitmap,
            color_r: 255,
            color_g: 0,
            color_b: 0,
            opacity,
            dst_x: 0,
            dst_y: 0,
        }
    }

    #[test]
    fn time_ms_floors_like_reference() {
        assert_eq!(time_ms(Time(1_999_999)), 1999);
        assert_eq!(time_ms(Time(2_000_000)), 2000);
        assert_eq!(time_ms(Time(0)), 0);
        assert_eq!(time_ms(Time(-1)), -1);
    }

    #[test]
    fn opaque_image_replaces_rgb_and_keeps_alpha() {
        let mut dst = vec![0u8, 0, 0, 200, 0, 0, 0, 200, 0, 0, 0, 200, 0, 0, 0, 200];
        let bitmap = [255u8; 4];
        let img = view(2, 2, 2, &bitmap, 255);
        assert!(blend_image(&mut dst, 2, 2, &img));
        for pixel in dst.chunks_exact(4) {
            assert_eq!(&pixel[..3], &[255, 0, 0]);
            assert_eq!(pixel[3], 200, "el alfa original se conserva");
        }
    }

    #[test]
    fn half_opacity_blends_like_reference() {
        let mut dst = vec![255u8; 4];
        let bitmap = [255u8; 1];
        let img = view(1, 1, 1, &bitmap, 128);
        assert!(blend_image(&mut dst, 1, 1, &img));
        // Pure red at 50% over white: R stays, G and B drop to about half.
        assert_eq!(dst[0], 255);
        assert_eq!(dst[1], 127);
        assert_eq!(dst[2], 127);
    }

    #[test]
    fn transparent_image_is_noop() {
        let mut dst = vec![10u8, 20, 30, 255];
        let bitmap = [255u8; 1];
        let img = view(1, 1, 1, &bitmap, 0);
        assert!(!blend_image(&mut dst, 1, 1, &img));
        assert_eq!(dst, [10, 20, 30, 255]);
    }

    #[test]
    fn out_of_bounds_columns_are_clipped() {
        let mut dst = vec![0u8; 2 * 4];
        let bitmap = [255u8, 255];
        let mut img = view(2, 1, 2, &bitmap, 255);
        img.dst_x = -1;
        assert!(blend_image(&mut dst, 2, 1, &img));
        assert_eq!(&dst[0..3], &[255, 0, 0]);
        assert_eq!(&dst[4..7], &[0, 0, 0]);
    }

    #[test]
    fn stride_larger_than_width_skips_padding() {
        let mut dst = vec![0u8; 2 * 4];
        // w=2, stride=4: two pixels + two of padding per row.
        let bitmap = [255u8, 255, 9, 9];
        let img = view(2, 1, 4, &bitmap, 255);
        assert!(blend_image(&mut dst, 2, 1, &img));
        assert_eq!(&dst[0..3], &[255, 0, 0]);
        assert_eq!(&dst[4..7], &[255, 0, 0]);
    }
}

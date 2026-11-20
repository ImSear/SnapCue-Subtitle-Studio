//! Minimal RGB8 image for the OCR engine, with cropping and bilinear
//! resizing equivalent to `cv2.resize(..., INTER_LINEAR)` (mapping with pixel
//! center `(dst + 0.5) * scale - 0.5`).

use super::OcrError;

/// Interleaved RGB8 image (row by row, no padding).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl ColorImage {
    /// Builds the image validating the buffer size.
    pub fn from_rgb8(width: u32, height: u32, rgb: Vec<u8>) -> Result<Self, OcrError> {
        if width == 0 || height == 0 || rgb.len() != width as usize * height as usize * 3 {
            return Err(OcrError::InvalidImage { width, height, len: rgb.len() });
        }
        Ok(Self { width, height, rgb })
    }

    /// Converts an RGBA buffer (for example, a video frame) to RGB.
    pub fn from_rgba8(width: u32, height: u32, rgba: &[u8]) -> Result<Self, OcrError> {
        if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
            return Err(OcrError::InvalidImage { width, height, len: rgba.len() });
        }
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for pixel in rgba.chunks_exact(4) {
            rgb.extend_from_slice(&pixel[..3]);
        }
        Ok(Self { width, height, rgb })
    }

    /// Crops the rectangle `[x0, x1) x [y0, y1)`; the coordinates must
    /// be inside the image and satisfy `x0 < x1`, `y0 < y1`.
    pub(crate) fn crop(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> Self {
        debug_assert!(x0 < x1 && y0 < y1 && x1 <= self.width && y1 <= self.height);
        let width = (x1 - x0) as usize;
        let height = (y1 - y0) as usize;
        let mut rgb = Vec::with_capacity(width * height * 3);
        for y in y0..y1 {
            let start = (y as usize * self.width as usize + x0 as usize) * 3;
            rgb.extend_from_slice(&self.rgb[start..start + width * 3]);
        }
        Self { width: width as u32, height: height as u32, rgb }
    }
}

/// Resizes with bilinear interpolation. Returns the RGB buffer of the
/// destination size.
pub(crate) fn resize_bilinear(src: &ColorImage, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let dst_w = dst_w.max(1) as usize;
    let dst_h = dst_h.max(1) as usize;
    if src.width as usize == dst_w && src.height as usize == dst_h {
        return src.rgb.clone();
    }
    let scale_x = src.width as f32 / dst_w as f32;
    let scale_y = src.height as f32 / dst_h as f32;
    let max_y = src.height as usize - 1;
    let max_x = src.width as usize - 1;
    let mut out = vec![0u8; dst_w * dst_h * 3];
    for dy in 0..dst_h {
        let sy = ((dy as f32 + 0.5) * scale_y - 0.5).max(0.0);
        let y0 = (sy.floor() as usize).min(max_y);
        let y1 = (y0 + 1).min(max_y);
        let fy = sy - y0 as f32;
        for dx in 0..dst_w {
            let sx = ((dx as f32 + 0.5) * scale_x - 0.5).max(0.0);
            let x0 = (sx.floor() as usize).min(max_x);
            let x1 = (x0 + 1).min(max_x);
            let fx = sx - x0 as f32;
            let i00 = (y0 * src.width as usize + x0) * 3;
            let i01 = (y0 * src.width as usize + x1) * 3;
            let i10 = (y1 * src.width as usize + x0) * 3;
            let i11 = (y1 * src.width as usize + x1) * 3;
            for channel in 0..3 {
                let top = src.rgb[i00 + channel] as f32 * (1.0 - fx)
                    + src.rgb[i01 + channel] as f32 * fx;
                let bottom = src.rgb[i10 + channel] as f32 * (1.0 - fx)
                    + src.rgb[i11 + channel] as f32 * fx;
                let value = top * (1.0 - fy) + bottom * fy;
                out[(dy * dst_w + dx) * 3 + channel] = value.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}


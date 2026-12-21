//! PP-OCRv5 CTC recognition: crop to 48 px high, width `320·r` with
//! zero padding and `x/127.5 − 1` normalization, following RapidOCR
//! (`ch_ppocr_rec.main.resize_norm_img` and `CTCLabelDecode`).

use super::image::{resize_bilinear, ColorImage};

pub(crate) const IMG_H: u32 = 48;
pub(crate) const IMG_W: u32 = 320;

/// Prepares the crop `[x0, x1) x [y0, y1)` for the model. Returns the
/// NCHW tensor and the total width used (after padding).
pub(crate) fn preprocess_crop(
    img: &ColorImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) -> Option<(Vec<f32>, u32)> {
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let crop_w = (x1 - x0) as f32;
    let crop_h = (y1 - y0) as f32;
    let ratio = crop_w / crop_h;
    let max_wh_ratio = (IMG_W as f32 / IMG_H as f32).max(ratio);
    let target_w = (IMG_H as f32 * max_wh_ratio) as u32; // Python's `int()`
    let resized_w = ((IMG_H as f32 * ratio).ceil() as u32).min(target_w).max(1);
    let crop = img.crop(x0, y0, x1, y1);
    let resized = resize_bilinear(&crop, resized_w, IMG_H);
    let plane = (IMG_H * target_w) as usize;
    let mut out = vec![0f32; plane * 3];
    for y in 0..IMG_H as usize {
        for x in 0..resized_w as usize {
            let source = (y * resized_w as usize + x) * 3;
            for channel in 0..3 {
                let value = resized[source + channel] as f32 / 127.5 - 1.0;
                out[channel * plane + y * target_w as usize + x] = value;
            }
        }
    }
    Some((out, target_w))
}

/// CTC decoding: `argmax` per step, consecutive repeated indices are
/// collapsed and `blank` (index 0) is dropped; confidence is the mean of
/// the kept probabilities (0 if no text remains), like RapidOCR.
pub(crate) fn decode(
    logits: &[f32],
    steps: usize,
    classes: usize,
    chars: &[String],
) -> (String, f32) {
    debug_assert_eq!(logits.len(), steps * classes);
    let mut text = String::new();
    let mut kept = 0usize;
    let mut total = 0f32;
    let mut previous = usize::MAX;
    for step in 0..steps {
        let row = &logits[step * classes..(step + 1) * classes];
        let (mut best, mut best_prob) = (0usize, f32::MIN);
        for (index, &value) in row.iter().enumerate() {
            if value > best_prob {
                best = index;
                best_prob = value;
            }
        }
        if best != 0 && best != previous {
            if let Some(character) = chars.get(best) {
                text.push_str(character);
                total += best_prob;
                kept += 1;
            }
        }
        previous = best;
    }
    let confidence = if kept == 0 { 0.0 } else { total / kept as f32 };
    (text, confidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars() -> Vec<String> {
        ["blank", "a", "b", "c", " "].iter().map(|s| s.to_string()).collect()
    }

    fn step(classes: usize, index: usize, high: f32) -> Vec<f32> {
        let mut row = vec![(1.0 - high) / (classes as f32 - 1.0); classes];
        row[index] = high;
        row
    }

    #[test]
    fn decode_collapses_duplicates_and_blank() {
        let chars = chars();
        let classes = chars.len();
        let mut logits = Vec::new();
        // a, a, blank, b, b, b, a → "aba"
        for index in [1usize, 1, 0, 2, 2, 2, 1] {
            logits.extend(step(classes, index, 0.8));
        }
        let (text, confidence) = decode(&logits, 7, classes, &chars);
        assert_eq!(text, "aba");
        assert!((confidence - 0.8).abs() < 1e-5);
    }

    #[test]
    fn decode_empty_when_only_blank() {
        let chars = chars();
        let classes = chars.len();
        let logits: Vec<f32> = step(classes, 0, 0.9).repeat(4);
        let (text, confidence) = decode(&logits, 4, classes, &chars);
        assert!(text.is_empty());
        assert_eq!(confidence, 0.0);
    }

    #[test]
    fn crop_tensor_has_zero_padded_width() {
        // Crop 100x20 → ratio 5 (< 320/48 = 6.67), target width
        // int(48 * 6.67) = 320, with content in the first 240 px.
        let image = ColorImage::from_rgb8(100, 20, vec![255; 100 * 20 * 3]).unwrap();
        let (tensor, width) = preprocess_crop(&image, 0, 0, 100, 20).unwrap();
        assert_eq!(width, 320);
        assert_eq!(tensor.len(), 3 * 48 * 320);
        let plane = 48 * 320;
        // Top-right corner: zero padding.
        assert_eq!(tensor[plane - 1], 0.0);
        // Content normalized to +1 (pure white).
        assert!((tensor[0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn wide_crop_grows_target_width() {
        let image = ColorImage::from_rgb8(200, 10, vec![128; 200 * 10 * 3]).unwrap();
        let (tensor, width) = preprocess_crop(&image, 0, 0, 200, 10).unwrap();
        assert_eq!(width, (48.0 * 20.0) as u32);
        assert_eq!(tensor.len(), 3 * 48 * width as usize);
    }
}

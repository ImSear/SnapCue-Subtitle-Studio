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


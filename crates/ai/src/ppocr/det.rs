//! PP-OCRv5 text line detection (DBNet probability map) with
//! RapidOCR 3.10's pre/postprocessing (`ch_ppocr_det`): shorter side 736
//! rounded to multiples of 32, `(x/255 − 0.5)/0.5` normalization, threshold
//! 0.3, box 0.5, 2×2 dilation, unclip 1.6 and at most 1000 candidates.
//!
//! Documented limitation: final boxes are axis-aligned (connected components
//! + rectangle expansion) instead of `minAreaRect` + pyclipper;
//! it is correct for horizontal text such as subtitles and avoids depending on
//! OpenCV from Rust.

use super::image::{resize_bilinear, ColorImage};

pub(crate) const LIMIT_SIDE_LEN: f32 = 736.0;
pub(crate) const THRESH: f32 = 0.3;
pub(crate) const BOX_THRESH: f32 = 0.5;
pub(crate) const UNCLIP_RATIO: f32 = 1.6;
pub(crate) const MAX_CANDIDATES: usize = 1000;
const MIN_SIZE: f32 = 3.0;

/// Detected box (axis-aligned) in original image coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DetBox {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub score: f32,
}

/// Preprocesses a frame for the detection model (NCHW `f32`).
/// Returns `(tensor, width, height)` with the resized size.
pub(crate) fn preprocess(img: &ColorImage) -> (Vec<f32>, u32, u32) {
    let width = img.width as f32;
    let height = img.height as f32;
    let min_side = width.min(height);
    // Thin bands and single-row crops must not turn into gigapixel tensors.
    // Never shrink the source to compensate for its aspect ratio.
    let ratio = (LIMIT_SIDE_LEN / min_side).min(4096.0 / width.max(height)).max(1.0);
    let resized_w = round_to_32((width * ratio) as i64 as f32);
    let resized_h = round_to_32((height * ratio) as i64 as f32);
    let resized = resize_bilinear(img, resized_w, resized_h);
    let plane = (resized_w * resized_h) as usize;
    let mut out = vec![0f32; plane * 3];
    for index in 0..plane {
        for channel in 0..3 {
            let value = resized[index * 3 + channel] as f32 / 255.0;
            out[channel * plane + index] = (value - 0.5) / 0.5;
        }
    }
    (out, resized_w, resized_h)
}

/// `int(round(v / 32) * 32)` with a minimum of 32 (Python `round` rounds to even
/// on ties; here it rounds away from zero, a negligible difference at
/// real sizes).
fn round_to_32(value: f32) -> u32 {
    (((value / 32.0).round() as i64 * 32).max(32)) as u32
}

/// Extracts the boxes from the probability map.
pub(crate) fn postprocess(
    prob: &[f32],
    width: u32,
    height: u32,
    orig_w: u32,
    orig_h: u32,
) -> Vec<DetBox> {
    let w = width as usize;
    let h = height as usize;
    debug_assert_eq!(prob.len(), w * h);

    // 1. Binarize and dilate 2×2 (RapidOCR `use_dilation: true`), which joins
    //    nearby glyphs before labeling. Anchors (1,1) like `cv2.dilate`
    //    with a 2×2 kernel.
    let mut mask = vec![false; w * h];
    for (index, &p) in prob.iter().enumerate() {
        mask[index] = p > THRESH;
    }
    let mut dilated = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            if mask[y * w + x] {
                dilated[y * w + x] = true;
                if x + 1 < w {
                    dilated[y * w + x + 1] = true;
                }
                if y + 1 < h {
                    dilated[(y + 1) * w + x] = true;
                    if x + 1 < w {
                        dilated[(y + 1) * w + x + 1] = true;
                    }
                }
            }
        }
    }

    // 2. Connected components (8-connected) over the dilated mask.
    let mut labels = vec![usize::MAX; w * h];
    let mut boxes: Vec<DetBox> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut next_label = 0usize;
    for start in 0..w * h {
        if !dilated[start] || labels[start] != usize::MAX {
            continue;
        }
        let label = next_label;
        next_label += 1;
        labels[start] = label;
        stack.push(start);
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0usize, 0usize);
        while let Some(index) = stack.pop() {
            let (x, y) = (index % w, index / w);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let neighbor = ny as usize * w + nx as usize;
                    if dilated[neighbor] && labels[neighbor] == usize::MAX {
                        labels[neighbor] = label;
                        stack.push(neighbor);
                    }
                }
            }
        }

        // 3. Minimum size filter (PaddleOCR `min_size` = 3).
        let box_w = (max_x - min_x + 1) as f32;
        let box_h = (max_y - min_y + 1) as f32;
        if box_w < MIN_SIZE || box_h < MIN_SIZE {
            continue;
        }

        // 4. Score: mean of the probability map inside the box
        //    (`box_score_fast` for axis-aligned boxes).
        let mut sum = 0f32;
        let mut count = 0usize;
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                sum += prob[y * w + x];
                count += 1;
            }
        }
        let score = sum / count as f32;
        if score < BOX_THRESH {
            continue;
        }

        // 5. Unclip: `d = area * ratio / perimeter` and expansion of each side
        //    (equivalent to pyclipper for axis-aligned rectangles).
        let area = box_w * box_h;
        let perimeter = 2.0 * (box_w + box_h);
        let d = area * UNCLIP_RATIO / perimeter;
        let x0 = (min_x as f32 - d).max(0.0);
        let y0 = (min_y as f32 - d).max(0.0);
        let x1 = (max_x as f32 + 1.0 + d).min(w as f32);
        let y1 = (max_y as f32 + 1.0 + d).min(h as f32);
        if x1 - x0 < MIN_SIZE + 2.0 || y1 - y0 < MIN_SIZE + 2.0 {
            continue;
        }
        boxes.push(DetBox { x0, y0, x1, y1, score });
        if boxes.len() >= MAX_CANDIDATES {
            break;
        }
    }

    // 6. Scale back to the original image coordinates and sort in reading
    //    order: boxes on the same line are grouped into 8 px bands
    //    (prevents a 1 px offset on the top edge from changing the order).
    let scale_x = orig_w as f32 / width as f32;
    let scale_y = orig_h as f32 / height as f32;
    for b in &mut boxes {
        b.x0 = (b.x0 * scale_x).clamp(0.0, orig_w as f32);
        b.x1 = (b.x1 * scale_x).clamp(0.0, orig_w as f32);
        b.y0 = (b.y0 * scale_y).clamp(0.0, orig_h as f32);
        b.y1 = (b.y1 * scale_y).clamp(0.0, orig_h as f32);
    }
    fn band(b: &DetBox) -> i64 {
        ((b.y0 + b.y1) * 0.5 / 8.0).round() as i64
    }
    boxes.sort_by(|a, b| band(a).cmp(&band(b)).then(a.x0.total_cmp(&b.x0)));
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_map(w: usize, h: usize, rect: (usize, usize, usize, usize), inside: f32, outside: f32) -> Vec<f32> {
        let mut map = vec![outside; w * h];
        for y in rect.1..rect.3 {
            for x in rect.0..rect.2 {
                map[y * w + x] = inside;
            }
        }
        map
    }

    #[test]
    fn one_block_becomes_one_expanded_box() {
        let map = solid_map(64, 64, (10, 10, 30, 20), 0.9, 0.1);
        let boxes = postprocess(&map, 64, 64, 64, 64);
        assert_eq!(boxes.len(), 1);
        let b = boxes[0];
        // The dilated box is 21x11 from (10,10); unclip adds
        // d = 21*11*1.6/(2*(21+11)) = 5.775 per side.
        assert!((b.x0 - (10.0 - 5.775)).abs() < 0.01, "x0 = {}", b.x0);
        assert!((b.y0 - (10.0 - 5.775)).abs() < 0.01, "y0 = {}", b.y0);
        assert!((b.x1 - (31.0 + 5.775)).abs() < 0.01, "x1 = {}", b.x1);
        assert!((b.y1 - (21.0 + 5.775)).abs() < 0.01, "y1 = {}", b.y1);
        // The score is evaluated over the dilated box 21x11: 200 pixels
        // from the original block (0.9) and 31 from the dilated border (0.1).
        let expected = (200.0 * 0.9 + 31.0 * 0.1) / 231.0;
        assert!((b.score - expected).abs() < 1e-5, "score = {}", b.score);
    }

    #[test]
    fn low_score_and_tiny_blocks_are_dropped() {
        // Large block but with average probability below 0.5.
        let map = solid_map(64, 64, (10, 10, 40, 30), 0.4, 0.0);
        assert!(postprocess(&map, 64, 64, 64, 64).is_empty());
        // 2x2 block (< min_size).
        let map = solid_map(64, 64, (10, 10, 12, 12), 0.9, 0.0);
        assert!(postprocess(&map, 64, 64, 64, 64).is_empty());
    }

    #[test]
    fn reading_order_is_top_to_bottom_then_left_to_right() {
        let mut map = solid_map(96, 96, (0, 0, 0, 0), 0.0, 0.0);
        for (rect, value) in [
            ((10, 60, 40, 80), 0.9f32),
            ((10, 10, 40, 30), 0.9),
            ((50, 60, 80, 80), 0.9),
        ] {
            for y in rect.1..rect.3 {
                for x in rect.0..rect.2 {
                    map[y * 96 + x] = value;
                }
            }
        }
        let boxes = postprocess(&map, 96, 96, 96, 96);
        assert_eq!(boxes.len(), 3);
        assert!(boxes[0].y0 < boxes[1].y0);
        assert!(boxes[1].x0 < boxes[2].x0);
        assert!((boxes[1].y0 - boxes[2].y0).abs() < 0.01);
    }

    #[test]
    fn boxes_scale_back_to_original_size() {
        let map = solid_map(64, 64, (10, 10, 30, 20), 0.9, 0.0);
        let scaled = postprocess(&map, 64, 64, 128, 32);
        assert_eq!(scaled.len(), 1);
        let b = scaled[0];
        assert!(b.x1 > 60.0 && b.x1 <= 128.0, "x1 = {}", b.x1);
        assert!(b.y1 <= 32.0, "y1 = {}", b.y1);
    }
}

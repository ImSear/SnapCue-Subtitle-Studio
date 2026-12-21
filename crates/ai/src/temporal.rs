//! Time-domain OCR. Frames use the editor's half-open presentation intervals.
use crate::ppocr::ColorImage;
use snapcue_contracts::{OcrResult, Time, VideoFrame, t};

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: Time,
    pub end: Time,
    pub text: String,
    pub confidence: f32,
    pub selected: bool,
}

#[derive(Default)]
pub struct Tracker {
    pub cues: Vec<Cue>,
    pub frames: usize,
    pub recognized: usize,
    anchor: Option<(Time, ColorImage)>,
    last: Option<(String, f32)>,
    continuous: bool,
}

impl Tracker {
    // Compare with the last recognized crop, never with a drifting frame.
    // In exact mode even a one-pixel change is recognized independently.
    pub fn push(
        &mut self,
        start: Time,
        end: Time,
        image: ColorImage,
        tolerant: bool,
        read: impl FnOnce(&ColorImage) -> Result<OcrResult, String>,
    ) -> Result<(), String> {
        if end <= start {
            return Ok(());
        }
        let reuse = self.anchor.as_ref().is_some_and(|(time, old)| {
            if (image.width, image.height) != (old.width, old.height) {
                return false;
            }
            image.rgb == old.rgb
                || (tolerant
                    && start.0 - time.0 < 350_000
                    && self.last.as_ref().is_some_and(|(_, c)| *c >= 0.9)
                    && image
                        .rgb
                        .iter()
                        .zip(&old.rgb)
                        .all(|(&a, &b)| a.abs_diff(b) <= 5))
        });
        if !reuse {
            let result = read(&image)?;
            self.recognized += 1;
            let mut conf = 1f32;
            let mut text = String::new();
            for item in result.items {
                let s = item.text.trim();
                if s.is_empty() {
                    continue;
                }
                if !text.is_empty() {
                    text.push_str("\\N")
                }
                text.push_str(s);
                conf = conf.min(item.confidence.clamp(0., 1.));
            }
            self.last = (!text.is_empty()).then_some((text, conf));
            self.anchor = Some((start, image));
        }
        self.frames += 1;
        let Some((text, confidence)) = &self.last else {
            self.continuous = false;
            return Ok(());
        };
        if self.continuous
            && let Some(prev) = self.cues.last_mut()
            && prev.end == start
            && prev.text == *text
        {
            prev.end = end;
            prev.confidence = prev.confidence.min(*confidence);
        } else {
            self.cues.push(Cue {
                start,
                end,
                text: text.clone(),
                confidence: *confidence,
                selected: true,
            });
        }
        self.continuous = true;
        Ok(())
    }
}

/// Normalized rectangle in source space, independent of the UI preview scale.
pub fn crop(frame: &VideoFrame, region: [f32; 4], contrast: bool) -> Result<ColorImage, String> {
    let [l, t, r, b] = region;
    let x0 = (l * frame.width as f32).floor() as usize;
    let y0 = (t * frame.height as f32).floor() as usize;
    let x1 = (r * frame.width as f32).ceil() as usize;
    let y1 = (b * frame.height as f32).ceil() as usize;
    let invalid = || t!("Zona de vídeo no válida").to_owned();
    if region.iter().any(|&v| !(0.0..=1.0).contains(&v))
        || x0 >= x1
        || y0 >= y1
        || x1 > frame.width as usize
        || y1 > frame.height as usize
        || frame.stride < 4 * x1
        || frame.stride.saturating_mul(y1) > frame.rgba.len()
    {
        return Err(invalid());
    }
    let mut rgb = Vec::with_capacity(3 * (x1 - x0) * (y1 - y0));
    for y in y0..y1 {
        let row = y * frame.stride;
        for p in frame.rgba[row + 4 * x0..row + 4 * x1].chunks_exact(4) {
            rgb.extend_from_slice(&p[..3])
        }
    }
    if contrast {
        for c in &mut rgb {
            *c = ((*c as i32 - 128) * 3 / 2 + 128).clamp(0, 255) as u8;
        }
    }
    ColorImage::from_rgb8((x1 - x0) as u32, (y1 - y0) as u32, rgb).map_err(|e| e.to_string())
}

/// Level a slanted baseline in a recognition copy. The source crop used as
/// the temporal comparison anchor is left untouched. A centered vertical
/// shear keeps every column and only interpolates along one axis.
pub fn deskew(image: &ColorImage, degrees: f32) -> Result<ColorImage, String> {
    let invalid = || t!("Zona de vídeo no válida").to_owned();
    if !(-20.0..=20.0).contains(&degrees) {
        return Err(invalid());
    }
    let (w, h) = (image.width as usize, image.height as usize);
    let slope = degrees.to_radians().tan();
    let pad = (slope.abs() * w.saturating_sub(1) as f32 * 0.5).ceil() as usize;
    let height = h + pad * 2;
    if w.checked_mul(height).is_none_or(|size| size > 16_777_216) || w * h * 3 != image.rgb.len() {
        return Err(invalid());
    }
    let mut pixels = vec![0u8; 3 * w * height];
    for x in 0..w {
        let offset = pad as f32 - slope * (x as f32 - (w - 1) as f32 * 0.5);
        let shift = offset.floor() as usize;
        let frac = offset - shift as f32;
        for y in 0..h {
            let src = 3 * (y * w + x);
            let dst = 3 * ((y + shift) * w + x);
            for c in 0..3 {
                let value = image.rgb[src + c] as f32;
                let carry = (value * frac).round() as u8;
                pixels[dst + c] =
                    pixels[dst + c].saturating_add((value as u8).saturating_sub(carry));
                if carry > 0 && y + shift + 1 < height {
                    pixels[dst + 3 * w + c] = carry;
                }
            }
        }
    }
    ColorImage::from_rgb8(image.width, height as u32, pixels).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::OcrItem;
    fn image(v: u8) -> ColorImage {
        ColorImage::from_rgb8(1, 1, vec![v; 3]).unwrap()
    }
    fn read(i: &ColorImage) -> Result<OcrResult, String> {
        let items = if i.rgb[0] == 0 {
            vec![]
        } else {
            vec![OcrItem {
                text: i.rgb[0].to_string(),
                confidence: 0.95,
                polygon: vec![],
                translation: None,
            }]
        };
        Ok(OcrResult {
            width: 1,
            height: 1,
            items,
        })
    }
    #[test]
    fn holds_exact_boundaries_and_keeps_single_frame_and_reappearance() {
        let mut tr = Tracker::default();
        let mut start = 0;
        for (v, end) in [(10, 41), (10, 83), (11, 99), (0, 154), (10, 222)] {
            tr.push(Time(start), Time(end), image(v), false, read)
                .unwrap();
            start = end;
        }
        assert_eq!((tr.frames, tr.recognized), (5, 4));
        assert_eq!(
            tr.cues
                .iter()
                .map(|c| (c.start.0, c.end.0))
                .collect::<Vec<_>>(),
            [(0, 83), (83, 99), (154, 222)]
        );
    }
    #[test]
    fn adaptive_mode_never_accumulates_drift() {
        let mut tr = Tracker::default();
        for (n, v) in [10, 13, 16, 19, 20].into_iter().enumerate() {
            let start = n as i64 * 200_000;
            tr.push(Time(start), Time(start + 200_000), image(v), true, read)
                .unwrap();
        }
        assert_eq!(tr.recognized, 3);
    }
    #[test]
    fn deskew_levels_rising_and_falling_baselines_without_cropping() {
        for sign in [1., -1.] {
            let mut pixels = vec![0u8; 3 * 41 * 15];
            for x in (0..41).step_by(4) {
                let y = if sign > 0. { 2 + x / 4 } else { 12 - x / 4 };
                pixels[(y * 41 + x) * 3] = 255;
            }
            let image = ColorImage::from_rgb8(41, 15, pixels).unwrap();
            assert_eq!(deskew(&image, 0.).unwrap(), image);
            let output = deskew(&image, sign * (0.25f32).atan().to_degrees()).unwrap();
            for x in (0..41).step_by(4) {
                assert!(output.rgb[(output.height as usize / 2 * 41 + x) * 3] >= 254);
            }
            assert!(deskew(&image, f32::NAN).is_err());
        }
    }
    #[test]
    fn crop_obeys_stride_and_source_pixels() {
        let f = VideoFrame {
            number: 0,
            pts: Time(0),
            width: 2,
            height: 2,
            stride: 12,
            rgba: (0..24).collect::<Vec<u8>>().into(),
        };
        assert_eq!(
            crop(&f, [0.5, 0., 1., 1.], false).unwrap().rgb,
            [4, 5, 6, 16, 17, 18]
        );
        assert!(crop(&f, [0., 1., 1., 1.], false).is_err());
    }
    #[test]
    fn one_hundred_signs_with_brief_gaps() {
        let mut tr = Tracker::default();
        for n in 0..100 {
            for (i, v) in [1 + n as u8, 1 + n as u8, 1 + n as u8, 0]
                .into_iter()
                .enumerate()
            {
                let t = (n * 4 + i) as i64;
                tr.push(Time(t), Time(t + 1), image(v), false, read)
                    .unwrap();
            }
        }
        assert_eq!((tr.cues.len(), tr.frames, tr.recognized), (100, 400, 200));
        for (n, c) in tr.cues.iter().enumerate() {
            assert_eq!((c.start.0, c.end.0), ((n * 4) as i64, (n * 4 + 3) as i64));
        }
    }
}

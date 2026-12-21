//! Native-size 4:2:0 SDR conversion for FFMS2 playback. The fixed-point grid,
//! rounding and edge extension match the packed bilinear output. Each decoder
//! checks the first converted picture against FFMS2 before trusting this path.
use crate::ffi::{FFMS_Frame, FfmsApi};

#[derive(Clone, Copy)]
pub(super) struct Plan {
    format: i32,
    deep: bool,
    matrix: i32,
    range: i32,
    // Signed Q13 coefficients for V→R, U→G, V→G and U→B.
    rgb: [i16; 4],
}

pub(super) fn available() -> bool {
    #[cfg(target_arch = "x86_64")]
    return std::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

impl Plan {
    pub(super) fn for_input(
        api: &FfmsApi,
        (matrix, range, format): (i32, i32, i32),
    ) -> Option<Self> {
        if !available() || !matches!(range, 0 | 1) || format < 0 {
            return None;
        }
        let rgb = match matrix {
            1 => [14686, -1747, -4366, 17305],
            2 | 5 | 6 => [13075, -3209, -6660, 16525],
            9 => [13752, -1535, -5328, 17545],
            _ => return None,
        };
        // Pixel format numbers belong to the loaded FFMS2, not the system FFmpeg.
        let deep = unsafe { (api.get_pix_fmt)(c"yuv420p10le".as_ptr()) } == format;
        if !deep && unsafe { (api.get_pix_fmt)(c"yuv420p".as_ptr()) } != format {
            return None;
        }
        Some(Self {
            format,
            deep,
            matrix,
            range,
            rgb,
        })
    }

    /// SAFETY: `frame` must be a live unscaled decoder frame. No other call to
    /// its video source may run while its three planes are borrowed.
    pub(super) unsafe fn convert(
        &self,
        frame: &FFMS_Frame,
        w: usize,
        h: usize,
        out: &mut [u8],
    ) -> bool {
        if frame.encoded_pixel_format != self.format
            || (frame.converted_pixel_format != -1 && frame.converted_pixel_format != self.format)
            || frame.scaled_width > 0
            || frame.scaled_height > 0
            || frame.encoded_width as usize != w
            || frame.encoded_height as usize != h
            || frame.color_space != self.matrix
            || frame.color_range != self.range
            || frame.interlaced_frame != 0
            || w < 32
            || h < 2
            || w % 2 != 0
            || h % 2 != 0
            || w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(out.len())
        {
            return false;
        }
        let mut strides = [0usize; 3];
        for (p, stride) in strides.iter_mut().enumerate() {
            let width = if p == 0 { w } else { w / 2 };
            *stride = frame.linesize[p].max(0) as usize;
            if frame.data[p].is_null() || *stride < width << usize::from(self.deep) {
                return false;
            }
        }
        // SAFETY: the format, dimensions and positive strides were checked above.
        // FFMS2 keeps the frame alive through the end of this call.
        unsafe {
            if self.deep {
                convert_rows::<true>(&frame.data, strides, w, h, self.rgb, out);
            } else {
                convert_rows::<false>(&frame.data, strides, w, h, self.rgb, out);
            }
        }
        true
    }
}

#[derive(Clone, Copy)]
struct Row {
    y: *const u8,
    u: [*const u8; 2],
    v: [*const u8; 2],
}

unsafe fn convert_rows<const DEEP: bool>(
    planes: &[*const u8; 4],
    stride: [usize; 3],
    w: usize,
    h: usize,
    rgb: [i16; 4],
    out: &mut [u8],
) {
    for (line, dst) in out.chunks_exact_mut(w * 4).take(h).enumerate() {
        // Odd lines coincide with a chroma row. Even lines lie halfway
        // between that row and the preceding one, extended at the top.
        // The last output line uses the same two-tap filter as the penultimate.
        let at = line.min(h - 2);
        let rows = [at.saturating_sub(1) / 2, at / 2];
        unsafe {
            let row = Row {
                y: planes[0].add(line * stride[0]),
                u: rows.map(|r| planes[1].add(r * stride[1])),
                v: rows.map(|r| planes[2].add(r * stride[2])),
            };
            let mut x = 0;
            #[cfg(target_arch = "x86_64")]
            if available() {
                // The vector kernel reads one extra chroma sample on each side.
                edges::<DEEP>(row, rgb, 0, 2, dst);
                x = vector::middle::<DEEP>(row, rgb, dst);
            }
            edges::<DEEP>(row, rgb, x, w, dst);
        }
    }
}

unsafe fn edges<const DEEP: bool>(
    row: Row,
    rgb: [i16; 4],
    start: usize,
    end: usize,
    out: &mut [u8],
) {
    let factor = if DEEP { 4 } else { 1 };
    let shift = if DEEP { 18 } else { 16 };
    let [rv, gu, gv, bu] = rgb.map(i32::from);
    let sample = |ptr: *const u8, i: usize| unsafe {
        if DEEP {
            ptr.cast::<u16>().add(i).read_unaligned() as i32
        } else {
            *ptr.add(i) as i32
        }
    };
    for x in start..end {
        let center = x / 2;
        let side = if x % 2 == 0 {
            center.saturating_sub(1)
        } else {
            (center + 1).min(out.len() / 8 - 1)
        };
        let chroma = |[a, b]: [*const u8; 2]| {
            3 * (sample(a, center) + sample(b, center)) + sample(a, side) + sample(b, side)
                - 1024 * factor
        };
        let u = chroma(row.u);
        let v = chroma(row.v);
        let y = (sample(row.y, x) - 16 * factor) * 8 * 9539 + (1 << (shift - 1));
        let channel = |n: i32| ((y + n) >> shift).clamp(0, 255) as u8;
        out[x * 4..x * 4 + 4].copy_from_slice(&[
            channel(rv * v),
            channel(gu * u + gv * v),
            channel(bu * u),
            255,
        ]);
    }
}

#[cfg(target_arch = "x86_64")]
mod vector {
    use super::Row;
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    unsafe fn eight<const DEEP: bool>(p: *const u8, x: usize) -> __m128i {
        unsafe {
            if DEEP {
                _mm_loadu_si128(p.add(2 * x).cast())
            } else {
                _mm_cvtepu8_epi16(_mm_loadl_epi64(p.add(x).cast()))
            }
        }
    }

    #[target_feature(enable = "avx2")]
    unsafe fn chroma<const DEEP: bool>([a, b]: [*const u8; 2], x: usize) -> __m256i {
        let sum = |i| unsafe { _mm_add_epi16(eight::<DEEP>(a, i), eight::<DEEP>(b, i)) };
        let (left, middle, right) = (sum(x - 1), sum(x), sum(x + 1));
        // Horizontal weights are 3:1 on the left and right sample of a pair.
        let base = _mm_sub_epi16(
            _mm_add_epi16(middle, _mm_slli_epi16::<1>(middle)),
            _mm_set1_epi16(if DEEP { 4096 } else { 1024 }),
        );
        let even = _mm_add_epi16(base, left);
        let odd = _mm_add_epi16(base, right);
        _mm256_set_m128i(_mm_unpackhi_epi16(even, odd), _mm_unpacklo_epi16(even, odd))
    }

    #[target_feature(enable = "avx2")]
    unsafe fn middle_impl<const DEEP: bool, const SHIFT: i32>(
        row: Row,
        [rv, gu, gv, bu]: [i16; 4],
        dst: &mut [u8],
    ) -> usize {
        let pair = |lo: i16, hi: i16| _mm256_set1_epi32((lo as u16 as i32) | ((hi as i32) << 16));
        let round = _mm256_set1_epi32(1 << (SHIFT - 1));
        let mut x = 2;
        while x + 18 <= dst.len() / 4 {
            let (y, u, v) = unsafe {
                let y = if DEEP {
                    _mm256_loadu_si256(row.y.add(2 * x).cast())
                } else {
                    _mm256_cvtepu8_epi16(_mm_loadu_si128(row.y.add(x).cast()))
                };
                (
                    _mm256_slli_epi16::<3>(_mm256_sub_epi16(
                        y,
                        _mm256_set1_epi16(if DEEP { 64 } else { 16 }),
                    )),
                    chroma::<DEEP>(row.u, x / 2),
                    chroma::<DEEP>(row.v, x / 2),
                )
            };
            // Each multiply-add computes two contributions before rounding.
            let yu = [_mm256_unpacklo_epi16(y, u), _mm256_unpackhi_epi16(y, u)];
            let yv = [_mm256_unpacklo_epi16(y, v), _mm256_unpackhi_epi16(y, v)];
            let finish = |n| _mm256_srai_epi32::<SHIFT>(_mm256_add_epi32(n, round));
            let red = yv.map(|s| finish(_mm256_madd_epi16(s, pair(9539, rv))));
            let blue = yu.map(|s| finish(_mm256_madd_epi16(s, pair(9539, bu))));
            let green = [0usize, 1].map(|i| {
                finish(_mm256_add_epi32(
                    _mm256_madd_epi16(yu[i], pair(9539, gu)),
                    _mm256_madd_epi16(yv[i], pair(0, gv)),
                ))
            });
            let words = |[lo, hi]: [__m256i; 2]| _mm256_packs_epi32(lo, hi);
            let interleave = |a, b| {
                _mm256_packus_epi16(_mm256_unpacklo_epi16(a, b), _mm256_unpackhi_epi16(a, b))
            };
            let rg = interleave(words(red), words(green));
            let ba = interleave(words(blue), _mm256_set1_epi16(255));
            let lo = _mm256_unpacklo_epi16(rg, ba);
            let hi = _mm256_unpackhi_epi16(rg, ba);
            // SAFETY: 16 complete pixels are in bounds. The two lanes of
            // each register hold pixels 0..4 and 8..12, then 4..8 and 12..16.
            unsafe {
                let p = dst.as_mut_ptr().add(x * 4).cast::<__m256i>();
                _mm256_storeu_si256(p, _mm256_permute2x128_si256::<0x20>(lo, hi));
                _mm256_storeu_si256(p.add(1), _mm256_permute2x128_si256::<0x31>(lo, hi));
            }
            x += 16;
        }
        x
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn middle<const DEEP: bool>(
        row: Row,
        rgb: [i16; 4],
        dst: &mut [u8],
    ) -> usize {
        unsafe {
            if DEEP {
                middle_impl::<true, 18>(row, rgb, dst)
            } else {
                middle_impl::<false, 16>(row, rgb, dst)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare<const DEEP: bool>() {
        for w in [32usize, 34, 36, 48, 50, 52, 510, 512, 1920, 3840] {
            let mut seed = 9u32;
            let mut samples = |n| -> Vec<u8> {
                let mut data = vec![0u8; (n + 5) * if DEEP { 2 } else { 1 }];
                for (i, sample) in data.iter_mut().enumerate() {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *sample = (seed >> 23) as u8;
                    if DEEP && i % 2 != 0 {
                        *sample &= 3;
                    }
                }
                data
            };
            let y = samples(w);
            let u = [samples(w / 2), samples(w / 2)];
            let v = [samples(w / 2), samples(w / 2)];
            let row = Row {
                y: y.as_ptr(),
                u: u.each_ref().map(|p| p.as_ptr()),
                v: v.each_ref().map(|p| p.as_ptr()),
            };
            for matrix in [
                [13075, -3209, -6660, 16525],
                [14686, -1747, -4366, 17305],
                [13752, -1535, -5328, 17545],
            ] {
                let mut expected = vec![0u8; w * 4];
                let mut result = vec![0u8; w * 4];
                unsafe {
                    edges::<DEEP>(row, matrix, 0, w, &mut expected);
                    #[cfg(target_arch = "x86_64")]
                    if available() {
                        edges::<DEEP>(row, matrix, 0, 2, &mut result);
                        let tail = vector::middle::<DEEP>(row, matrix, &mut result);
                        edges::<DEEP>(row, matrix, tail, w, &mut result);
                        assert!(
                            result == expected,
                            "incorrect lanes at width {w}, deep {DEEP}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn vector_matches_scalar_including_padded_ten_bit_and_odd_chroma_widths() {
        compare::<false>();
        compare::<true>();
    }
}

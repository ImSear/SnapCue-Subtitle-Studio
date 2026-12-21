//! HDR video conversion (PQ or HLG, BT.2020) to sRGB BT.709 RGBA8 on the CPU.
//!
//! Per-pixel pipeline, on the `rgba64le` delivered by FFMS2:
//! 1. EOTF: ST 2084 (PQ) gives nits directly; HLG applies the inverse of its OETF and
//!    the BT.2100 OOTF with 1000 nominal nits.
//! 2. BT.2390 curve (EETF in the PQ domain) on the BT.2020 luminance, from the
//!    source peak down to the SDR reference white (203 nits = 1.0). The
//!    resulting gain is applied to the three channels so as not to shift the hue.
//! 3. BT.2020 → BT.709 linear matrix, clipped to [0, 1].
//! 4. sRGB OETF and 8-bit quantization.
//!
//! The PQ and HLG EOTFs and the sRGB OETF are read from tables of 65 536 entries (one per
//! 16-bit code). The work is split into row bands with `std::thread::scope`.
//!
//! Limitation: the YUV to RGB matrix is applied by FFMS2 (`FFMS_SetInputFormatV`), so
//! the colors depend on the file declaring its matrix correctly.

use snapcue_contracts::{HdrKind, TRANSFER_HLG, TRANSFER_PQ};
#[cfg(test)]
use snapcue_contracts::{error, tf, Result};
use std::sync::OnceLock;
use std::thread;

/// SDR reference white in nits: 1.0 in the sRGB output.
pub const SDR_WHITE_NITS: f32 = 203.0;
/// Source peak when the metadata does not declare it.
pub const DEFAULT_PEAK_NITS: f32 = 1000.0;
/// HLG nominal peak (BT.2100) for the OOTF.
const HLG_NOMINAL_PEAK_NITS: f32 = 1000.0;
/// HLG system gamma for 1000 nits (BT.2100).
const HLG_GAMMA: f32 = 1.2;

// ST 2084 (PQ), BT.2100.
const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f32 = 2392.0 / 4096.0 * 32.0;

// HLG, BT.2100.
const HLG_A: f32 = 0.178_832_77;
const HLG_B: f32 = 0.284_668_92;
const HLG_C: f32 = 0.559_910_73;

/// BT.2020 luminance coefficients (Y of the primaries).
pub const LUMA_BT2020: [f32; 3] = [0.2627, 0.6780, 0.0593];

/// BT.2020 linear → BT.709 linear matrix (BT.2087), by rows.
pub const BT2020_TO_BT709: [[f32; 3]; 3] = [
    [1.6605, -0.5876, -0.0728],
    [-0.1246, 1.1329, -0.0083],
    [-0.0182, -0.1006, 1.1187],
];

/// Entries of each table (16-bit codes).
const LUT_SIZE: usize = 1 << 16;

/// HDR type according to the transfer characteristic (H.273).
pub fn hdr_kind_from_transfer(transfer: u8) -> HdrKind {
    match transfer {
        TRANSFER_PQ => HdrKind::Pq,
        TRANSFER_HLG => HdrKind::Hlg,
        _ => HdrKind::None,
    }
}

/// Inverse EOTF of ST 2084 (PQ) on the normalized scale: 1.0 = 10 000 nits.
/// Returns the PQ code (0..1) of a normalized luminance.
pub fn pq_oetf(luminance: f32) -> f32 {
    let y = luminance.clamp(0.0, 1.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y)).powf(PQ_M2)
}

/// EOTF of ST 2084 (PQ): code (0..1) → normalized luminance (1.0 = 10 000 nits).
pub fn pq_eotf(code: f32) -> f32 {
    let p = code.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    let num = (p - PQ_C1).max(0.0);
    let den = PQ_C2 - PQ_C3 * p;
    (num / den).powf(1.0 / PQ_M1)
}

/// Inverse of the HLG OETF: code (0..1) → linear scene light (0..1).
pub fn hlg_oetf_inverse(code: f32) -> f32 {
    let e = code.clamp(0.0, 1.0);
    if e <= 0.5 {
        e * e / 3.0
    } else {
        (((e - HLG_C) / HLG_A).exp() + HLG_B) / 12.0
    }
}

/// sRGB OETF (IEC 61966-2-1): linear light (0..1) → code (0..1).
pub fn srgb_oetf(linear: f32) -> f32 {
    let v = linear.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// BT.2390 curve (EETF in the PQ domain) on absolute luminance in nits.
///
/// Below the knee (`1.5·maxLum − 0.5`, in PQ normalized to the source)
/// the curve is the identity; above it, a Hermite spline reaches `target_peak`
/// with zero slope. It is monotonic and never exceeds `target_peak`. If the source
/// already fits the target, nothing changes.
#[cfg(test)]
fn bt2390_eetf(nits: f32, source_peak: f32, target_peak: f32) -> f32 {
    tone_curve(source_peak, target_peak)(nits)
}

/// The two peak luminances are constant throughout a frame. Calculate their PQ
/// coordinates once per band, keeping the same transfer function for every pixel.
fn tone_curve(source_peak: f32, target_peak: f32) -> impl Fn(f32) -> f32 {
    let source_pq = pq_oetf(source_peak / 10_000.0);
    let target_pq = pq_oetf(target_peak / 10_000.0);
    let max_lum = target_pq / source_pq;
    let knee = 1.5 * max_lum - 0.5;
    move |nits: f32| {
        if source_peak <= target_peak {
            return nits;
        }
        let x = (pq_oetf(nits.clamp(0.0, source_peak) / 10_000.0) / source_pq).clamp(0.0, 1.0);
        let mapped = if x <= knee {
            x
        } else {
            let t = (x - knee) / (1.0 - knee);
            let t2 = t * t;
            let t3 = t2 * t;
            (2.0 * t3 - 3.0 * t2 + 1.0) * knee
                + (t3 - 2.0 * t2 + t) * (1.0 - knee)
                + (-2.0 * t3 + 3.0 * t2) * max_lum
        };
        pq_eotf(mapped * source_pq) * 10_000.0
    }
}

/// Table of the EOTF (PQ: nits; HLG: scene light) indexed by 16-bit code.
fn input_lut(kind: HdrKind) -> &'static [f32] {
    static PQ: OnceLock<Vec<f32>> = OnceLock::new();
    static HLG: OnceLock<Vec<f32>> = OnceLock::new();
    match kind {
        HdrKind::Hlg => HLG.get_or_init(|| {
            (0..LUT_SIZE)
                .map(|code| hlg_oetf_inverse(code as f32 / 65_535.0))
                .collect()
        }),
        _ => PQ.get_or_init(|| {
            (0..LUT_SIZE)
                .map(|code| pq_eotf(code as f32 / 65_535.0) * 10_000.0)
                .collect()
        }),
    }
}

/// 8-bit sRGB OETF indexed by linear light quantized to 16 bits.
fn srgb_lut() -> &'static [u8] {
    static LUT: OnceLock<Vec<u8>> = OnceLock::new();
    LUT.get_or_init(|| {
        (0..LUT_SIZE)
            .map(|index| (srgb_oetf(index as f32 / 65_535.0) * 255.0).round() as u8)
            .collect()
    })
}

/// Conversion mode from `rgba64le` to RGBA8.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Conversion {
    /// No curve: the high byte of each channel is taken (the codes are read as sRGB).
    Plain,
    /// Full tone mapping. `source_peak_nits` is the source peak.
    ToneMap { kind: HdrKind, source_peak_nits: f32 },
}

/// Converts a packed `rgba64le` frame (8 bytes per pixel, no padding)
/// to packed sRGB RGBA8. The output alpha is always 255.
#[cfg(test)]
fn rgb64_to_rgba8(src: &[u8], width: usize, height: usize, conversion: Conversion) -> Result<Vec<u8>> {
    let row_in = width * 8;
    let row_out = width * 4;
    if src.len() != row_in * height {
        return Err(error(tf!(
            "Fotograma HDR de {len} bytes; se esperaban {expected}",
            len = src.len(),
            expected = row_in * height
        )));
    }
    let mut out = vec![0u8; row_out * height];
    convert_rows(src, row_in, &mut out, width, conversion);
    Ok(out)
}

/// Read FFMS2 rows directly. The final row does not need to include trailing padding.
pub(crate) fn convert_rows(src: &[u8], stride: usize, out: &mut [u8], width: usize, conversion: Conversion) {
    if out.is_empty() {
        return;
    }
    let row_out = width * 4;
    let height = out.len() / row_out;
    let threads = thread::available_parallelism().map_or(1, |n| n.get()).min(height).min(out.len().div_ceil(256 * 1024));
    if threads == 1 {
        convert_rows_band(src, stride, out, row_out, conversion);
        return;
    }
    let rows_per_band = height.div_ceil(threads);
    thread::scope(|scope| {
        for (band, dst) in out.chunks_mut(rows_per_band * row_out).enumerate() {
            let rows = dst.len() / row_out;
            let first = band * rows_per_band * stride;
            let source = &src[first..first + (rows - 1) * stride + width * 8];
            scope.spawn(move || convert_rows_band(source, stride, dst, row_out, conversion));
        }
    });
}

fn convert_rows_band(src: &[u8], stride: usize, dst: &mut [u8], row_out: usize, conversion: Conversion) {
    if stride == row_out * 2 {
        convert_band(src, dst, conversion);
    } else {
        for (source, target) in src.chunks(stride).zip(dst.chunks_exact_mut(row_out)) {
            convert_band(&source[..row_out * 2], target, conversion);
        }
    }
}

/// Converts a block of full rows (`src` 8 bytes per pixel, `dst` 4).
fn convert_band(src: &[u8], dst: &mut [u8], conversion: Conversion) {
    match conversion {
        Conversion::Plain => {
            for (pixel, out) in src.chunks_exact(8).zip(dst.chunks_exact_mut(4)) {
                out[0] = pixel[1];
                out[1] = pixel[3];
                out[2] = pixel[5];
                out[3] = 255;
            }
        }
        Conversion::ToneMap { kind, source_peak_nits } => {
            let input = input_lut(kind);
            let srgb = srgb_lut();
            let curve = tone_curve(source_peak_nits, SDR_WHITE_NITS);
            for (pixel, out) in src.chunks_exact(8).zip(dst.chunks_exact_mut(4)) {
                let codes = [
                    u16::from_le_bytes([pixel[0], pixel[1]]),
                    u16::from_le_bytes([pixel[2], pixel[3]]),
                    u16::from_le_bytes([pixel[4], pixel[5]]),
                ];
                let mut rgb = codes.map(|code| input[code as usize]);
                if kind == HdrKind::Hlg {
                    rgb = hlg_display_light(rgb);
                }
                let rgb = tone_map_linear(rgb, &curve);
                for channel in 0..3 {
                    out[channel] = srgb[(rgb[channel] * 65_535.0 + 0.5) as usize];
                }
                out[3] = 255;
            }
        }
    }
}

/// HLG OOTF: scene light per channel → display light in nits (1000 nominal nits).
fn hlg_display_light(scene: [f32; 3]) -> [f32; 3] {
    let ys = dot(LUMA_BT2020, scene);
    if ys <= 0.0 {
        return [0.0; 3];
    }
    let gain = HLG_NOMINAL_PEAK_NITS * ys.powf(HLG_GAMMA - 1.0);
    scene.map(|value| value * gain)
}

/// Light in nits (BT.2020 linear) → BT.709 linear normalized to SDR white, with the curve
/// BT.2390 applied to the luminance and the same gain for the three channels.
fn tone_map_linear(nits: [f32; 3], curve: &impl Fn(f32) -> f32) -> [f32; 3] {
    let y = dot(LUMA_BT2020, nits);
    let gain = if y > 1e-6 {
        curve(y) / y
    } else {
        1.0
    };
    let scaled = nits.map(|value| value * gain / SDR_WHITE_NITS);
    BT2020_TO_BT709.map(|row| dot(row, scaled).clamp(0.0, 1.0))
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f32, expected: f32, tolerance: f32) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "obtenido {actual}, esperado {expected} (±{tolerance})"
        );
    }

    /// 16-bit code of the PQ level for an absolute luminance.
    fn pq_code16(nits: f32) -> u16 {
        (pq_oetf(nits / 10_000.0) * 65_535.0).round() as u16
    }

    #[test]
    fn pq_eotf_known_points() {
        assert_eq!(pq_eotf(0.0), 0.0);
        close(pq_eotf(1.0) * 10_000.0, 10_000.0, 0.5);
        // PQ code 0.5 is about 92 nits.
        close(pq_eotf(0.5) * 10_000.0, 92.2, 0.5);
        // 100 nits is code 0.5081 (ST 2084).
        close(pq_oetf(0.01), 0.5081, 1e-3);
    }

    #[test]
    fn pq_round_trip_is_identity() {
        for step in 0..=20 {
            let code = step as f32 / 20.0;
            close(pq_oetf(pq_eotf(code)), code, 1e-4);
        }
    }

    #[test]
    fn hlg_inverse_known_points() {
        assert_eq!(hlg_oetf_inverse(0.0), 0.0);
        // The HLG knee is at 0.5, and the scene light there is 1/12.
        close(hlg_oetf_inverse(0.5), 1.0 / 12.0, 1e-4);
        // Continuity on both sides of the knee.
        close(hlg_oetf_inverse(0.5 - 1e-4), hlg_oetf_inverse(0.5 + 1e-4), 1e-3);
        close(hlg_oetf_inverse(1.0), 1.0, 1e-3);
    }

    #[test]
    fn srgb_oetf_known_points() {
        assert_eq!(srgb_oetf(0.0), 0.0);
        close(srgb_oetf(1.0), 1.0, 1e-6);
        // 18% middle gray (linear) is 118/255 in sRGB.
        close(srgb_oetf(0.18), 0.4614, 1e-3);
        close(srgb_oetf(0.003_130_8), 0.04045, 1e-3);
    }

    #[test]
    fn bt2390_is_identity_when_source_fits_target() {
        assert_eq!(bt2390_eetf(50.0, 100.0, 203.0), 50.0);
        assert_eq!(bt2390_eetf(150.0, SDR_WHITE_NITS, SDR_WHITE_NITS), 150.0);
    }

    #[test]
    fn bt2390_is_monotonic_bounded_and_ends_at_target() {
        let mut previous = -1.0f32;
        for step in 0..=400 {
            let nits = 10f32.powf(step as f32 / 100.0 - 2.0); // 0.01 … 10 000 nits
            let mapped = bt2390_eetf(nits.min(1000.0), 1000.0, SDR_WHITE_NITS);
            assert!(mapped >= previous - 1e-3, "no monótona en {nits} nits");
            assert!(mapped <= SDR_WHITE_NITS + 1e-3, "pasa del destino en {nits} nits: {mapped}");
            previous = mapped;
        }
        close(bt2390_eetf(0.0, 1000.0, SDR_WHITE_NITS), 0.0, 1e-3);
        close(bt2390_eetf(1000.0, 1000.0, SDR_WHITE_NITS), SDR_WHITE_NITS, 0.5);
    }

    #[test]
    fn bt2390_compresses_highlights_above_the_knee() {
        // Above the knee the output moves away from the identity.
        let mapped = bt2390_eetf(800.0, 1000.0, SDR_WHITE_NITS);
        assert!(mapped < 800.0 && mapped > 150.0, "{mapped}");
    }

    #[test]
    fn bt2020_to_bt709_matches_the_primaries() {
        // The matrix is derived from the BT.2020 and BT.709 chromaticities (D65, in f64)
        // and compared with the constants of the table.
        let bt709 = rgb_to_xyz([(0.640, 0.330), (0.300, 0.600), (0.150, 0.060)]);
        let bt2020 = rgb_to_xyz([(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)]);
        let derived = mat_mul(mat_inv(bt709), bt2020);
        for row in 0..3 {
            for column in 0..3 {
                let expected = BT2020_TO_BT709[row][column] as f64;
                assert!(
                    (derived[row][column] - expected).abs() < 2e-3,
                    "[{row}][{column}] = {} frente a {expected}",
                    derived[row][column]
                );
            }
        }
    }

    #[test]
    fn bt2020_to_bt709_keeps_white_and_grey() {
        for row in BT2020_TO_BT709 {
            close(row.iter().sum::<f32>(), 1.0, 1e-3);
        }
    }

    /// Linear RGB → XYZ with D65 white (f64), by columns of primaries.
    fn rgb_to_xyz(primaries: [(f64, f64); 3]) -> [[f64; 3]; 3] {
        let white = (0.3127 / 0.3290, 1.0, (1.0 - 0.3127 - 0.3290) / 0.3290);
        let columns: Vec<[f64; 3]> = primaries
            .iter()
            .map(|&(x, y)| [x / y, 1.0, (1.0 - x - y) / y])
            .collect();
        let m = [
            [columns[0][0], columns[1][0], columns[2][0]],
            [columns[0][1], columns[1][1], columns[2][1]],
            [columns[0][2], columns[1][2], columns[2][2]],
        ];
        let s = mat_vec(mat_inv(m), [white.0, white.1, white.2]);
        [
            [m[0][0] * s[0], m[0][1] * s[1], m[0][2] * s[2]],
            [m[1][0] * s[0], m[1][1] * s[1], m[1][2] * s[2]],
            [m[2][0] * s[0], m[2][1] * s[1], m[2][2] * s[2]],
        ]
    }

    fn mat_mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
        let mut out = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                out[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        out
    }

    fn mat_vec(a: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
        [0, 1, 2].map(|i| a[i][0] * v[0] + a[i][1] * v[1] + a[i][2] * v[2])
    }

    fn mat_inv(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        let mut out = [[0.0; 3]; 3];
        out[0][0] = (m[1][1] * m[2][2] - m[1][2] * m[2][1]) / det;
        out[0][1] = (m[0][2] * m[2][1] - m[0][1] * m[2][2]) / det;
        out[0][2] = (m[0][1] * m[1][2] - m[0][2] * m[1][1]) / det;
        out[1][0] = (m[1][2] * m[2][0] - m[1][0] * m[2][2]) / det;
        out[1][1] = (m[0][0] * m[2][2] - m[0][2] * m[2][0]) / det;
        out[1][2] = (m[0][2] * m[1][0] - m[0][0] * m[1][2]) / det;
        out[2][0] = (m[1][0] * m[2][1] - m[1][1] * m[2][0]) / det;
        out[2][1] = (m[0][1] * m[2][0] - m[0][0] * m[2][1]) / det;
        out[2][2] = (m[0][0] * m[1][1] - m[0][1] * m[1][0]) / det;
        out
    }

    #[test]
    fn transfer_codes_select_hdr_kind() {
        assert_eq!(hdr_kind_from_transfer(16), HdrKind::Pq);
        assert_eq!(hdr_kind_from_transfer(18), HdrKind::Hlg);
        assert_eq!(hdr_kind_from_transfer(1), HdrKind::None);
        assert_eq!(hdr_kind_from_transfer(13), HdrKind::None);
    }

    #[test]
    fn reference_white_lands_near_sdr_white() {
        // A 203-nit PQ white (the reference white) comes out near 1.0 in sRGB.
        let code = pq_code16(SDR_WHITE_NITS);
        let src: Vec<u8> = [code, code, code, 65_535]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let out = rgb64_to_rgba8(
            &src,
            1,
            1,
            Conversion::ToneMap {
                kind: HdrKind::Pq,
                source_peak_nits: DEFAULT_PEAK_NITS,
            },
        )
        .unwrap();
        assert!(out[0] >= 225, "blanco de referencia: {}", out[0]);
        assert_eq!(out[0], out[1]);
        assert_eq!(out[1], out[2]);
        assert_eq!(out[3], 255);
    }

    #[test]
    fn neutral_grey_stays_neutral() {
        let code = pq_code16(40.0);
        let src: Vec<u8> = [code, code, code, 65_535]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let out = rgb64_to_rgba8(
            &src,
            1,
            1,
            Conversion::ToneMap {
                kind: HdrKind::Pq,
                source_peak_nits: DEFAULT_PEAK_NITS,
            },
        )
        .unwrap();
        assert_eq!(out[0], out[1]);
        assert_eq!(out[1], out[2]);
    }

    #[test]
    fn plain_conversion_takes_the_high_byte() {
        let src = [0x34u8, 0x12, 0x78, 0x56, 0xBC, 0x9A, 0xFF, 0xFF];
        let out = rgb64_to_rgba8(&src, 1, 1, Conversion::Plain).unwrap();
        assert_eq!(out, vec![0x12, 0x56, 0x9A, 255]);
    }

    #[test]
    fn wrong_length_is_rejected() {
        assert!(rgb64_to_rgba8(&[0u8; 7], 1, 1, Conversion::Plain).is_err());
    }

    #[test]
    fn padded_rows_match_packed_even_without_last_row_padding() {
        let (width, height) = (321usize, 289usize);
        let stride = width * 8 + 24;
        let padded: Vec<_> = (0..stride * height - 24).map(|i| (i * 17) as u8).collect();
        let packed: Vec<_> = padded.chunks(stride).flat_map(|row| row[..width * 8].iter().copied()).collect();
        for mode in [Conversion::Plain, Conversion::ToneMap { kind: HdrKind::Pq, source_peak_nits: 1000.0 }] {
            let mut actual = vec![0; width * height * 4];
            convert_rows(&padded, stride, &mut actual, width, mode);
            assert_eq!(actual, rgb64_to_rgba8(&packed, width, height, mode).unwrap());
        }
    }

    #[test]
    fn banded_conversion_matches_a_serial_pass() {
        // Odd height, not divisible by the number of bands: the partition must not change the result.
        let (width, height) = (9usize, 37usize);
        let src: Vec<u8> = (0..width * height * 8).map(|i| (i * 31 % 251) as u8).collect();
        let conversion = Conversion::ToneMap {
            kind: HdrKind::Pq,
            source_peak_nits: 1000.0,
        };
        let banded = rgb64_to_rgba8(&src, width, height, conversion).unwrap();
        let mut serial = vec![0u8; width * height * 4];
        convert_band(&src, &mut serial, conversion);
        assert_eq!(banded, serial);
    }

    #[test]
    fn hlg_pipeline_produces_plausible_levels() {
        // HLG 0.75 is ~0.33 scene light; with the 1000-nit OOTF it ends up below white.
        let code = (0.75f32 * 65_535.0).round() as u16;
        let src: Vec<u8> = [code, code, code, 65_535]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let out = rgb64_to_rgba8(
            &src,
            1,
            1,
            Conversion::ToneMap {
                kind: HdrKind::Hlg,
                source_peak_nits: DEFAULT_PEAK_NITS,
            },
        )
        .unwrap();
        assert!(out[0] > 60 && out[0] < 250, "HLG 0.75 → {}", out[0]);
    }
}

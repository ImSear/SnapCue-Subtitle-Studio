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

use searsub_contracts::{error, tf, HdrKind, Result, TRANSFER_HLG, TRANSFER_PQ};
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
pub fn bt2390_eetf(nits: f32, source_peak: f32, target_peak: f32) -> f32 {
    if source_peak <= target_peak {
        return nits;
    }
    let source_pq = pq_oetf(source_peak / 10_000.0);
    let target_pq = pq_oetf(target_peak / 10_000.0);
    let max_lum = target_pq / source_pq;
    let knee = 1.5 * max_lum - 0.5;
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
pub fn rgb64_to_rgba8(src: &[u8], width: usize, height: usize, conversion: Conversion) -> Result<Vec<u8>> {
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
    if out.is_empty() {
        return Ok(out);
    }
    let threads = thread::available_parallelism().map_or(1, |n| n.get()).min(height);
    let rows_per_band = height.div_ceil(threads);
    thread::scope(|scope| {
        for (band, dst) in out.chunks_mut(rows_per_band * row_out).enumerate() {
            let rows = dst.len() / row_out;
            let first = band * rows_per_band * row_in;
            let source = &src[first..first + rows * row_in];
            scope.spawn(move || convert_band(source, dst, conversion));
        }
    });
    Ok(out)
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
                let rgb = tone_map_linear(rgb, source_peak_nits);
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
fn tone_map_linear(nits: [f32; 3], source_peak_nits: f32) -> [f32; 3] {
    let y = dot(LUMA_BT2020, nits);
    let gain = if y > 1e-6 {
        bt2390_eetf(y, source_peak_nits, SDR_WHITE_NITS) / y
    } else {
        1.0
    };
    let scaled = nits.map(|value| value * gain / SDR_WHITE_NITS);
    BT2020_TO_BT709.map(|row| dot(row, scaled).clamp(0.0, 1.0))
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}


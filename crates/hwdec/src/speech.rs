//! Optional FFmpeg audio filtering. Works without a graphics adapter.
#[cfg(has_swr)]
unsafe extern "C" {
    fn sc_speech_16k(
        samples: *const f32,
        frames: i64,
        channels: i32,
        rate: i32,
        out: *mut f32,
        count: i64,
    ) -> i32;
}

/// Return None for unsupported inputs or a stub build. Callers retain their
/// portable path. Conversion uses only a small scratch buffer in addition to
/// the returned vector and never retains the source.
pub fn mono_16k(input: &[f32], channels: u16, rate: u32) -> Option<Vec<f32>> {
    #[cfg(not(has_swr))]
    {
        let _ = (input, channels, rate);
        None
    }
    #[cfg(has_swr)]
    {
        if !(1..=64).contains(&channels)
            || !(16001..=384000).contains(&rate)
            || !input.len().is_multiple_of(channels as usize)
        {
            return None;
        }
        let frames = input.len() / channels as usize;
        let count = (frames.checked_mul(16000)?.checked_add(rate as usize / 2)?) / rate as usize;
        if count == 0 {
            return Some(vec![]);
        }
        let mut out = vec![0f32; count];
        // SAFETY: the input contains exactly frames*channels floats. The output is
        // exclusive, count is a hard cap, and neither pointer escapes the call.
        let rc = unsafe {
            sc_speech_16k(
                input.as_ptr(),
                frames as i64,
                channels.into(),
                rate as i32,
                out.as_mut_ptr(),
                count as i64,
            )
        };
        (rc == 0).then_some(out)
    }
}

#[cfg(all(test, has_swr))]
mod tests {
    use super::*;
    #[test]
    fn voice_filter_rejects_aliasing_and_preserves_levels_and_length() {
        for rate in [44100, 48000, 96000] {
            let signal = |hz: f64| {
                (0..rate * 2)
                    .flat_map(|i| {
                        [
                            (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin() as f32,
                            0.,
                        ]
                    })
                    .collect::<Vec<_>>()
            };
            for hz in [997., 12000.] {
                let samples = signal(hz);
                let t = std::time::Instant::now();
                let out = mono_16k(&samples, 2, rate).unwrap();
                let us = t.elapsed().as_micros();
                assert_eq!(out.len(), 32000);
                let rms =
                    (out[800..31200].iter().map(|v| (v * v) as f64).sum::<f64>() / 30400.).sqrt();
                eprintln!("filtered rate={rate} hz={hz} rms={rms:.7} elapsed_us={us}");
                if hz < 8000. {
                    assert!((rms - 0.353553).abs() < 0.001)
                } else {
                    assert!(rms < 0.0001)
                }
            }
        }
        assert!(mono_16k(&[0.; 3], 2, 48000).is_none());
    }
}

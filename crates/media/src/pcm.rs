//! PCM store backed by a memory-mapped temporary file.
//!
//! Tracks that do not fit the RAM budget (`AUDIO_RAM_LIMIT_BYTES`)
//! are decoded into an anonymous memory-mapped file: consumers of the
//! `AudioBuffer` keep reading `&[f32]` (via [`SampleStore`]) and the
//! operating system decides how much stays resident. The file is deleted
//! when the last descriptor/mapping is closed, so nothing is left behind after the session.

use memmap2::{Mmap, MmapMut};
use snapcue_contracts::{error, t, tf, Result, SampleStore};

/// `f32` samples in a read-only memory-mapped temporary file.
///
/// Built in two phases: `build` fills the region (still writable) and
/// then the mapping becomes read-only. The shared map (`Arc` in
/// [`snapcue_contracts::AudioSamples::Stored`]) can stay alive even if the
/// original file no longer exists by name.
#[derive(Debug)]
pub struct MappedPcm {
    map: Mmap,
    samples: usize,
}

impl MappedPcm {
    /// Creates the store with `len` samples and fills them with `fill`.
    pub fn build(len: usize, fill: impl FnOnce(&mut [f32]) -> Result<()>) -> Result<Self> {
        let bytes = len
            .checked_mul(std::mem::size_of::<f32>())
            .ok_or_else(|| error(t!("audio en disco: tamaño de muestras desbordado")))?;
        if bytes == 0 {
            return Err(error(t!("audio en disco: no se crea un archivo mapeado vacío")));
        }
        let file = tempfile::tempfile()
            .map_err(|e| error(tf!("audio en disco: no se pudo crear el archivo temporal: {e}", e = e)))?;
        file.set_len(bytes as u64)
            .map_err(|e| error(tf!("audio en disco: no se pudo reservar {bytes} bytes: {e}", bytes = bytes, e = e)))?;
        let mut map = unsafe { MmapMut::map_mut(&file) }
            .map_err(|e| error(tf!("audio en disco: no se pudo mapear: {e}", e = e)))?;
        {
            // SAFETY: the region is page-aligned (more than 4-byte alignment) and
            // is exactly `len * 4` bytes; it is only accessed as `[f32]`
            // while the mapping is alive (the mapping precedes the view).
            let region =
                unsafe { std::slice::from_raw_parts_mut(map.as_mut_ptr().cast::<f32>(), len) };
            fill(region)?;
        }
        let map = map
            .make_read_only()
            .map_err(|e| error(tf!("audio en disco: no se pudo cerrar el mapeo: {e}", e = e)))?;
        Ok(Self { map, samples: len })
    }

    /// Samples of the store.
    pub fn len(&self) -> usize {
        self.samples
    }

    /// No samples (empty stores are never built, but the API is complete).
    pub fn is_empty(&self) -> bool {
        self.samples == 0
    }
}

impl SampleStore for MappedPcm {
    fn samples(&self) -> &[f32] {
        // SAFETY: the mapping lives as long as `self` does and was made read-only
        // after being filled; `samples` is exactly `len`.
        unsafe { std::slice::from_raw_parts(self.map.as_ptr().cast::<f32>(), self.samples) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_fills_and_reads_back() {
        let pcm = MappedPcm::build(4, |region| {
            for (index, value) in region.iter_mut().enumerate() {
                *value = index as f32 * 0.5;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(pcm.len(), 4);
        assert!(!pcm.is_empty());
        assert_eq!(pcm.samples(), [0.0, 0.5, 1.0, 1.5]);
    }

    #[test]
    fn build_propagates_fill_error() {
        let err = MappedPcm::build(8, |_| Err(error("fallo simulado"))).unwrap_err();
        assert!(err.to_string().contains("fallo simulado"), "{err}");
    }

    #[test]
    fn build_rejects_empty_region() {
        assert!(MappedPcm::build(0, |_| Ok(())).is_err());
    }

    #[test]
    fn addresses_are_sliceable_out_of_ram() {
        // A large store (> 1 MiB) behaves like a normal slice.
        let count = 300_000; // 1.2 MB of f32
        let pcm = MappedPcm::build(count, |region| {
            for (index, value) in region.iter_mut().enumerate() {
                *value = index as f32;
            }
            Ok(())
        })
        .unwrap();
        let store: std::sync::Arc<dyn SampleStore> = std::sync::Arc::new(pcm);
        assert_eq!(store.samples().len(), count);
        assert_eq!(store.samples()[count - 1], (count - 1) as f32);
        let window = &store.samples()[1_000..1_004];
        assert_eq!(window, [1_000.0, 1_001.0, 1_002.0, 1_003.0]);
    }
}

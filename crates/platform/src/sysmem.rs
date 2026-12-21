//! Physical memory of the machine (to recommend the speech recognition mode).

use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

fn status() -> Option<MEMORYSTATUSEX> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is initialized with its size, as the API requires.
    unsafe { GlobalMemoryStatusEx(&mut status).ok()? };
    Some(status)
}

/// Total physical RAM in MB, or `None` if Windows does not report it.
pub fn total_ram_mb() -> Option<u64> {
    status().map(|s| s.ullTotalPhys / (1024 * 1024))
}

/// Memory still free for programs, in MB: the physical RAM available and what the system can still commit (RAM plus
/// page file). A process dies when either runs out, so the smaller one is what counts.
pub fn available_mb() -> Option<u64> {
    status().map(|s| (s.ullAvailPhys.min(s.ullAvailPageFile)) / (1024 * 1024))
}

#[cfg(test)]
mod tests {
    #[test]
    fn el_equipo_declara_algo_de_memoria() {
        let mb = super::total_ram_mb().expect("GlobalMemoryStatusEx");
        assert!(mb >= 512, "{mb} MB");
        let free = super::available_mb().expect("memoria disponible");
        assert!(free > 0 && free <= mb * 4, "{free} MB libres de {mb}");
    }
}

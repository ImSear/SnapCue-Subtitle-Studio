//! Free space on the volume containing the cache.
//!
//! `docs/IMPLEMENTATION.md` (line 52): "check free space". The
//! catalog queries the volume before writing payloads: if there is no margin,
//! it first evicts unpinned entries and, if it still does not fit, fails with a
//! clear error instead of leaving partial writes.

use snapcue_contracts::{error, tf, Result};
use std::{
    os::windows::ffi::OsStrExt,
    path::Path,
};
use windows::{core::PCWSTR, Win32::Storage::FileSystem::GetDiskFreeSpaceExW};

/// Bytes available to the user on the volume containing `path`.
pub fn free_space(path: &Path) -> Result<u64> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut available),
            None,
            None,
        )
    }
    .map_err(|e| {
        error(tf!(
            "caché: no se pudo consultar el espacio libre de '{path}': {e}",
            path = path.display(),
            e = e
        ))
    })?;
    Ok(available)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_free_space_on_existing_volumes() {
        let dir = tempfile::tempdir().unwrap();
        let free = free_space(dir.path()).unwrap();
        assert!(free > 0, "un volumen real tiene espacio libre");

        // The current working directory is also on a real volume.
        let from_cwd = free_space(Path::new(".")).unwrap();
        assert!(from_cwd > 0);
    }

    #[test]
    fn nonexistent_path_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-existe").join("mas-adentro");
        assert!(free_space(&missing).is_err());
    }
}

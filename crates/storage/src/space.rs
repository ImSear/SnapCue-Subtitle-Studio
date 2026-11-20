//! Free space on the volume containing the cache.
//!
//! `docs/IMPLEMENTATION.md` (line 52): "check free space". The
//! catalog queries the volume before writing payloads: if there is no margin,
//! it first evicts unpinned entries and, if it still does not fit, fails with a
//! clear error instead of leaving partial writes.

use searsub_contracts::{error, tf, Result};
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


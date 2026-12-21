//! Credentials in the Windows store (Credential Manager).
//!
//! `docs/IMPLEMENTATION.md`: keys never go to logs or the repository;
//! they are stored as persistent generic credentials on the local machine
//! (`CRED_PERSIST_LOCAL_MACHINE`). This module is the only boundary that
//! touches the store.
//!
//! The application's credentials are named `snapcue/<key>`. Versions released before the rename used the prefix
//! `searsub/`: such a credential moves to the new name the first time it is read.

use snapcue_contracts::{error, t, tf, Result};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
            CRED_TYPE_GENERIC,
        },
    },
};

/// Prefix of the application's credentials.
const SECRET_PREFIX: &str = "snapcue/";
/// Prefix the same credentials had before the rename.
const LEGACY_SECRET_PREFIX: &str = "searsub/";

/// Old name of `name`, when it is one of the application's credentials.
fn legacy_name(name: &str) -> Option<String> {
    name.strip_prefix(SECRET_PREFIX).map(|rest| format!("{LEGACY_SECRET_PREFIX}{rest}"))
}

/// Stores (or replaces) the secret `name` → `secret`.
pub fn store_secret(name: &str, secret: &str) -> Result<()> {
    write_secret(name, secret)?;
    // A copy under the old name would come back after a later delete of the new one.
    if let Some(legacy) = legacy_name(name) {
        let _ = remove_secret(&legacy);
    }
    Ok(())
}

fn write_secret(name: &str, secret: &str) -> Result<()> {
    if name.is_empty() {
        return Err(error(t!("credencial: nombre vacío")));
    }
    let mut target = wide(name);
    let mut user = wide("SnapCue");
    let mut blob = secret.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    unsafe { CredWriteW(&credential, 0) }
        .map_err(|e| error(tf!("credencial: no se pudo guardar '{name}': {e}", name = name, e = e)))
}

/// Reads the secret `name`; `None` if it does not exist. A credential still under its old name is moved to `name`.
pub fn read_secret(name: &str) -> Result<Option<String>> {
    if let Some(value) = fetch_secret(name)? {
        return Ok(Some(value));
    }
    let Some(legacy) = legacy_name(name) else {
        return Ok(None);
    };
    let Some(value) = fetch_secret(&legacy)? else {
        return Ok(None);
    };
    // If the new copy cannot be written, the old one keeps working.
    if write_secret(name, &value).is_ok() {
        let _ = remove_secret(&legacy);
    }
    Ok(Some(value))
}

fn fetch_secret(name: &str) -> Result<Option<String>> {
    if name.is_empty() {
        return Err(error(t!("credencial: nombre vacío")));
    }
    let target = wide(name);
    let mut raw: *mut CREDENTIALW = std::ptr::null_mut();
    match unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut raw) } {
        Ok(()) => {}
        Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(None),
        Err(e) => return Err(error(tf!("credencial: no se pudo leer '{name}': {e}", name = name, e = e))),
    }
    if raw.is_null() {
        return Ok(None);
    }
    let value = unsafe {
        let credential = &*raw;
        let bytes = std::slice::from_raw_parts(
            credential.CredentialBlob,
            credential.CredentialBlobSize as usize,
        );
        let value = String::from_utf8_lossy(bytes).into_owned();
        CredFree(raw as *const core::ffi::c_void);
        value
    };
    Ok(Some(value))
}

/// Deletes the secret `name` (and its copy under the old name). `true` if it existed; deleting twice is `false`.
pub fn delete_secret(name: &str) -> Result<bool> {
    let existed = remove_secret(name)?;
    let legacy_existed = match legacy_name(name) {
        Some(legacy) => remove_secret(&legacy)?,
        None => false,
    };
    Ok(existed || legacy_existed)
}

fn remove_secret(name: &str) -> Result<bool> {
    if name.is_empty() {
        return Err(error(t!("credencial: nombre vacío")));
    }
    let target = wide(name);
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(true),
        Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(false),
        Err(e) => Err(error(tf!("credencial: no se pudo borrar '{name}': {e}", name = name, e = e))),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_under_the_old_name_moves_when_it_is_read() {
        let key = format!(
            "tests/legacy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        );
        let name = format!("{SECRET_PREFIX}{key}");
        let legacy = format!("{LEGACY_SECRET_PREFIX}{key}");
        assert_eq!(legacy_name(&name).as_deref(), Some(legacy.as_str()));
        assert_eq!(legacy_name("other/key"), None);

        write_secret(&legacy, "clave-antigua").unwrap();
        assert_eq!(read_secret(&name).unwrap().as_deref(), Some("clave-antigua"));
        assert_eq!(fetch_secret(&legacy).unwrap(), None, "the old name is gone");
        assert_eq!(fetch_secret(&name).unwrap().as_deref(), Some("clave-antigua"));

        // Deleting also removes a copy that was never read under the new name.
        write_secret(&legacy, "otra").unwrap();
        assert!(delete_secret(&name).unwrap());
        assert_eq!(fetch_secret(&legacy).unwrap(), None);
        assert_eq!(read_secret(&name).unwrap(), None);
        assert!(!delete_secret(&name).unwrap());

        // Storing under the new name drops the old copy.
        write_secret(&legacy, "vieja").unwrap();
        store_secret(&name, "nueva").unwrap();
        assert_eq!(fetch_secret(&legacy).unwrap(), None);
        assert_eq!(read_secret(&name).unwrap().as_deref(), Some("nueva"));
        assert!(delete_secret(&name).unwrap());
    }
}

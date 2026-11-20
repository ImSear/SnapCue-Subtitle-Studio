//! Credentials in the Windows store (Credential Manager).
//!
//! `docs/IMPLEMENTATION.md`: keys never go to logs or the repository;
//! they are stored as persistent generic credentials on the local machine
//! (`CRED_PERSIST_LOCAL_MACHINE`). This module is the only boundary that
//! touches the store.

use searsub_contracts::{error, t, tf, Result};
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

/// Stores (or replaces) the secret `name` → `secret`.
pub fn store_secret(name: &str, secret: &str) -> Result<()> {
    if name.is_empty() {
        return Err(error(t!("credencial: nombre vacío")));
    }
    let mut target = wide(name);
    let mut user = wide("SearSubAI");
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

/// Reads the secret `name`; `None` if it does not exist.
pub fn read_secret(name: &str) -> Result<Option<String>> {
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

/// Deletes the secret `name`. `true` if it existed; deleting twice is `false`.
pub fn delete_secret(name: &str) -> Result<bool> {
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

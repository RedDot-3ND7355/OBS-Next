//! Stream keys in Windows Credential Manager ("Generic credentials",
//! target `OBS-Next/stream-key/<id>`), so profile files only hold an id.
//! Elsewhere (other systems) there's no store: keys stay in the file.

/// Credential Manager target for a key id.
fn target(id: &str) -> String {
    format!("OBS-Next/stream-key/{id}")
}

/// A new id for a stream key (unique enough: time + counter).
pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{nanos:x}-{:x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Store `key` under `id`, then read it back: Ok only if it's really there
/// (only then may the profile file drop the key). `label` names it in
/// Credential Manager.
pub fn store(id: &str, label: &str, key: &str) -> Result<(), String> {
    imp::write(&target(id), label, key)?;
    match imp::read(&target(id))? {
        Some(k) if k == key => Ok(()),
        _ => Err("the key didn't read back the same".into()),
    }
}

/// The key stored under `id` (None: there's none).
pub fn load(id: &str) -> Result<Option<String>, String> {
    imp::read(&target(id))
}

/// Forget the key stored under `id` (gone already is fine).
pub fn delete(id: &str) {
    imp::delete(&target(id));
}

/// Other secrets (e.g. "twitch-token"), stored as `OBS-Next/<name>`.
pub fn store_named(name: &str, value: &str) -> Result<(), String> {
    imp::write(&format!("OBS-Next/{name}"), name, value)
}

pub fn load_named(name: &str) -> Option<String> {
    imp::read(&format!("OBS-Next/{name}")).ok().flatten()
}

pub fn delete_named(name: &str) {
    imp::delete(&format!("OBS-Next/{name}"));
}

#[cfg(windows)]
mod imp {
    use win62::core::{HRESULT, PCWSTR, PWSTR};
    use win62::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS,
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    /// ERROR_NOT_FOUND: no credential with that target.
    const NOT_FOUND: HRESULT = HRESULT::from_win32(1168);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn write(target: &str, label: &str, secret: &str) -> Result<(), String> {
        let mut t = wide(target);
        let mut user = wide(label);
        let mut blob = secret.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(t.as_mut_ptr()),
            UserName: PWSTR(user.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // The buffers outlive the call; Windows copies what it keeps.
        unsafe { CredWriteW(&cred, 0) }.map_err(|e| e.message())
    }

    pub fn read(target: &str) -> Result<Option<String>, String> {
        let t = wide(target);
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        match unsafe { CredReadW(PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None, &mut p) } {
            Ok(()) if !p.is_null() => {
                // Copy the secret out, then free Windows' buffer.
                let bytes = unsafe {
                    let c = &*p;
                    if c.CredentialBlob.is_null() {
                        Vec::new()
                    } else {
                        std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
                            .to_vec()
                    }
                };
                unsafe { CredFree(p as *const std::ffi::c_void) };
                String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|_| "the stored key isn't text".to_string())
            }
            Ok(()) => Ok(None),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(e.message()),
        }
    }

    pub fn delete(target: &str) {
        let t = wide(target);
        let _ = unsafe { CredDeleteW(PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None) };
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn write(_target: &str, _label: &str, _secret: &str) -> Result<(), String> {
        Err("no credential store on this system".into())
    }

    pub fn read(_target: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    pub fn delete(_target: &str) {}
}

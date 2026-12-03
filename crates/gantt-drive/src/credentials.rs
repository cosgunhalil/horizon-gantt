//! Keeps the Google sign-in (the refresh token) in Windows Credential Manager, where
//! Windows protects it with the user's login. It shows up there as
//! "HorizonGantt/google-drive" and is removed by Sign out.

/// The Credential Manager entry for the Drive sign-in.
pub const TARGET: &str = "HorizonGantt/google-drive";

#[cfg(windows)]
mod imp {
    use std::io;

    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };
    use windows::core::{PCWSTR, PWSTR};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn load(target: &str) -> Option<String> {
        let name = wide(target);
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `name` is NUL-terminated; on success `cred` points to a credential
        // that Windows allocated and that is freed below.
        unsafe {
            CredReadW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred).ok()?;
            let c = &*cred;
            let blob = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            let token = String::from_utf8(blob.to_vec()).ok();
            CredFree(cred as *const _);
            token
        }
    }

    pub fn save(target: &str, secret: &str) -> io::Result<()> {
        let mut name = wide(target);
        let mut user = wide("Horizon Gantt");
        let mut blob = secret.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` points into the buffers above, alive for the call.
        unsafe { CredWriteW(&cred, 0) }.map_err(io::Error::other)
    }

    pub fn delete(target: &str) -> io::Result<()> {
        let name = wide(target);
        // SAFETY: `name` is NUL-terminated.
        match unsafe { CredDeleteW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
            Err(e) => Err(io::Error::other(e)),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;

    pub fn load(_target: &str) -> Option<String> {
        None
    }

    pub fn save(_target: &str, _secret: &str) -> io::Result<()> {
        Err(io::Error::other("storing the sign-in is only supported on Windows"))
    }

    pub fn delete(_target: &str) -> io::Result<()> {
        Ok(())
    }
}

/// The stored refresh token, if the user is signed in.
pub fn load() -> Option<String> {
    imp::load(TARGET)
}

pub fn save(refresh_token: &str) -> std::io::Result<()> {
    imp::save(TARGET, refresh_token)
}

/// Forgets the sign-in (no error if there is none).
pub fn delete() -> std::io::Result<()> {
    imp::delete(TARGET)
}

#[cfg(all(test, windows))]
mod tests {
    use super::imp;

    #[test]
    fn save_load_delete_round_trip() {
        let target = format!("HorizonGantt/test-{}", std::process::id());
        assert_eq!(imp::load(&target), None);
        imp::save(&target, "1//refresh-token").unwrap();
        assert_eq!(imp::load(&target).as_deref(), Some("1//refresh-token"));
        imp::save(&target, "replaced").unwrap();
        assert_eq!(imp::load(&target).as_deref(), Some("replaced"));
        imp::delete(&target).unwrap();
        assert_eq!(imp::load(&target), None);
        imp::delete(&target).unwrap();
    }
}

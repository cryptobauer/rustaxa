//! Select the default data directory from the passwd entry for the daemon's real UID.

use anyhow::{Context, Result, ensure};
use std::ffi::{CStr, OsStr};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// Resolve the account independently of the environment of a service or container.
pub(super) fn default_data_dir() -> Result<PathBuf> {
    let mut buffer = vec![0u8; 4096];
    loop {
        let mut entry = MaybeUninit::<libc::passwd>::uninit();
        let mut found = std::ptr::null_mut();
        // SAFETY: Each pointer refers to writable storage for the duration of the call.
        let status = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE {
            let size = buffer
                .len()
                .checked_mul(2)
                .context("passwd entry is too large")?;
            buffer.resize(size, 0);
            continue;
        }
        ensure!(
            status == 0 && !found.is_null(),
            "cannot resolve the daemon's passwd home"
        );
        // SAFETY: A successful lookup with a non-null result initializes the entry.
        // Its non-null string fields are NUL-terminated and borrow the live buffer.
        let home = unsafe {
            let directory = (*found).pw_dir;
            ensure!(!directory.is_null(), "missing passwd home");
            CStr::from_ptr(directory)
        };
        let home = PathBuf::from(OsStr::from_bytes(home.to_bytes()));
        ensure!(home.is_absolute(), "passwd home must be an absolute path");
        return Ok(home.join(".taraxa/data"));
    }
}

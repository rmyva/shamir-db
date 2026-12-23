//! Whether the OS process may run the superuser recovery.

#[cfg(windows)]
use std::ptr;
#[cfg(windows)]
use windows_sys::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, WinBuiltinAdministratorsSid,
};

/// Effective uid 0.
#[cfg(unix)]
pub fn process_is_privileged() -> bool {
    rustix::process::geteuid().as_raw() == 0
}

/// Elevated Administrator: the Administrators group is enabled in the token.
/// A non-elevated administrator has it deny-only, which does not count.
#[cfg(windows)]
pub fn process_is_privileged() -> bool {
    // `u64` storage keeps the SID aligned; 72 bytes hold the largest SID (68).
    let mut sid = [0u64; 9];
    let mut size = std::mem::size_of_val(&sid) as u32;
    // SAFETY: `sid` is writable for `size` bytes; this SID needs no domain.
    let created = unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            ptr::null_mut(),
            sid.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if created == 0 {
        return false;
    }
    let mut member = 0;
    // SAFETY: a null token means the calling thread's effective token, `sid`
    // holds the SID written above and `member` is a valid out pointer.
    let checked =
        unsafe { CheckTokenMembership(ptr::null_mut(), sid.as_mut_ptr().cast(), &mut member) };
    checked != 0 && member != 0
}

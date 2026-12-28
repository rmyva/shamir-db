//! Windows implementation: an atomically created directory with an
//! explicit protected one-ACE DACL, and a full owner/DACL verification at
//! every open.
//!
//! All Win32 FFI of this feature lives here. The module (and the whole
//! dependency on `windows-sys`) is `#[cfg(windows)]`; every `unsafe` block
//! carries a `// SAFETY:` comment.

use std::ffi::c_void;
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_INSUFFICIENT_BUFFER, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, CONTAINER_INHERIT_ACE, OBJECT_INHERIT_ACE, PSID,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// `FILE_ALL_ACCESS` = `STANDARD_RIGHTS_REQUIRED | SYNCHRONIZE`
/// (`0x1F01FF`). Defined here (rather than imported) so the expected ACE
/// mask is explicit and independent of where windows-sys re-exports it.
const FILE_ALL_ACCESS: u32 = 0x001f_01ff;

/// Win32 `FILE_ATTRIBUTE_REPARSE_POINT` — a junction/symlink/mount point
/// bit; set on anything that is not a plain on-disk directory entry.
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// SDDL for a directory: `D:` protected (`P`) DACL, one inheritable ACE
/// allowing `FA` (FILE_ALL_ACCESS) to the current user SID.
const DIRECTORY_SDDL: &str = "D:P(A;OICI;FA;;;<sid>)";
/// SDDL for a named pipe: `D:` protected (`P`) DACL, one ACE allowing
/// `GA` (Generic All) to the current user SID.
const PIPE_SDDL: &str = "D:P(A;;GA;;;<sid>)";

mod access;
mod file;

pub use access::{current_user, handle_access, path_access, AccessEntry, EntryKind, ObjectAccess};
pub use file::private_file_repair;

// ── Public safe API ───────────────────────────────────────────────────

/// Creates `path` (one level; the parent must exist) that only the current
/// OS account can access. The directory is created ATOMICALLY with an
/// explicit security descriptor `D:P(A;OICI;FA;;;<current-user-SID>)`
/// (protected DACL, one inheritable full-access ACE for the current
/// process token's user SID) — never "create then fix up". An already
/// existing path is accepted only if [`verify_private_dir`] passes.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok() {
        return verify_private_dir(path);
    }
    let sec_desc = OwnerOnlySecurityDescriptor::from_sddl(DIRECTORY_SDDL)?;
    let wide = path_to_wide(path)?;
    // SAFETY: `wide` is a valid null-terminated UTF-16 string for the
    // duration of this call; `sec_desc.as_security_attributes()` points at
    // a valid `SECURITY_ATTRIBUTES` owned by `sec_desc`, which outlives
    // the call. `CreateDirectoryW` copies the descriptor, it does not
    // retain the pointer.
    let ok = unsafe { CreateDirectoryW(wide.as_ptr(), sec_desc.as_security_attributes()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    verify_private_dir(path)
}

/// Creates `path` (one level; the parent must exist) with a protected
/// owner-only DACL, refusing when anything already occupies the path.
///
/// Race-free: `CreateDirectoryW` is an exclusive-create primitive — it
/// fails with `ERROR_ALREADY_EXISTS` if the path exists (including as a
/// symlink/junction), and the protected DACL
/// `D:P(A;OICI;FA;;;<current-user-SID>)` is applied in the SAME syscall,
/// never "create then fix up". There is no adopt path that could take over
/// or delete a pre-existing directory. Post-create verification-failure
/// cleanup is not practically testable: `CreateDirectoryW` applies the
/// protected DACL atomically; removing the empty directory preserves the
/// no-leak invariant regardless.
pub fn create_exclusive_private_dir(path: &Path) -> io::Result<()> {
    let sec_desc = OwnerOnlySecurityDescriptor::from_sddl(DIRECTORY_SDDL)?;
    let wide = path_to_wide(path)?;
    // SAFETY: `wide` is a valid null-terminated UTF-16 string for the
    // duration of this call; `sec_desc.as_security_attributes()` points at
    // a valid `SECURITY_ATTRIBUTES` owned by `sec_desc`, which outlives
    // the call. `CreateDirectoryW` copies the descriptor, it does not
    // retain the pointer.
    let ok = unsafe { CreateDirectoryW(wide.as_ptr(), sec_desc.as_security_attributes()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if let Err(verify_error) = verify_private_dir(path) {
        let _ = fs::remove_dir(path);
        return Err(verify_error);
    }
    Ok(())
}

/// Verifies `path` is a real directory and NOT a reparse point (checked
/// via `symlink_metadata`, i.e. without following links), that its owner
/// is the current user SID, and that its DACL is exactly the one private
/// ACE. Any violation is [`io::ErrorKind::PermissionDenied`] with a
/// message naming what failed.
///
/// The exact checks, and what each enforces:
/// - reparse-point bit (via `symlink_metadata`): the path is a real
///   directory, never a symlink/junction;
/// - owner: the current process token's user;
/// - security-descriptor control word:
///   `SE_DACL_PRESENT` set AND the DACL pointer non-null (a NULL DACL
///   would grant everyone) AND `SE_DACL_PROTECTED` set (no inherited ACE
///   from the parent can contribute access);
/// - DACL walk: `AceCount == 1`, and the single ACE has type allow
///   (`ACCESS_ALLOWED_ACE_TYPE`), flags exactly `OBJECT_INHERIT_ACE |
///   CONTAINER_INHERIT_ACE` (SDDL `OICI`), mask exactly `FILE_ALL_ACCESS`,
///   and the current user's SID.
///
/// The DACL is checked by WALKING it (owner, ACE count,
/// ACE type/flags/mask/SID), not by comparing SDDL strings: walking is
/// exact (a second ACE, a wrong mask, a wrong owner or an unprotected
/// DACL each fail with their own message) and does not depend on SDDL
/// canonicalisation round-trips. This matches what
/// [`create_private_dir`] produces (`D:P(A;OICI;FA;;;<sid>)`).
pub fn verify_private_dir(path: &Path) -> io::Result<()> {
    // `symlink_metadata` does not follow the final component: a junction
    // or symlink reports the reparse-point bit here.
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(denied("path is not a directory"));
    }
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(denied("path is a reparse point (symlink or junction)"));
    }

    let me = current_user_sid_string()?;
    verify_access(&path_access(path)?, &me)
}

/// Checks owner, control bits and the one expected ACE.
fn verify_access(access: &ObjectAccess, me: &str) -> io::Result<()> {
    let Some(owner) = &access.owner else {
        return Err(denied("directory has no owner"));
    };
    if owner != me {
        return Err(denied("directory is owned by another account"));
    }
    if !access.present {
        return Err(denied("directory has no DACL (SE_DACL_PRESENT unset)"));
    }
    // A NULL DACL grants EVERYONE full access.
    let Some(entries) = &access.entries else {
        return Err(denied("directory has a NULL DACL"));
    };
    if !access.protected {
        return Err(denied(
            "directory DACL is not protected (SE_DACL_PROTECTED unset)",
        ));
    }
    let [ace] = entries.as_slice() else {
        return Err(denied(&format!(
            "directory DACL has {} ACEs, expected exactly 1",
            entries.len()
        )));
    };
    if ace.kind != EntryKind::Allow {
        return Err(denied("directory DACL ACE is not an allow ACE"));
    }
    // Exactly OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE (SDDL `OICI`):
    // child files and subdirectories inherit it, nothing else.
    if ace.flags != (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) as u8 {
        return Err(denied(
            "directory DACL ACE has unexpected inheritance flags",
        ));
    }
    if ace.mask != FILE_ALL_ACCESS {
        return Err(denied("directory DACL ACE is not full access"));
    }
    if ace.sid.as_deref() != Some(me) {
        return Err(denied("directory DACL ACE grants another account"));
    }
    Ok(())
}

/// RAII owner of a Win32 `SECURITY_DESCRIPTOR` restricting access to the
/// current process token's user SID, plus the `SECURITY_ATTRIBUTES`
/// wrapper the Win32 create calls (`CreateNamedPipe`, `CreateDirectoryW`)
/// expect. `ConvertStringSecurityDescriptorToSecurityDescriptorW`
/// allocates the descriptor via `LocalAlloc` — freed on `Drop` via
/// `LocalFree`.
pub struct OwnerOnlySecurityDescriptor {
    attrs: SECURITY_ATTRIBUTES,
}

// SAFETY: the owned `SECURITY_DESCRIPTOR` buffer is only ever read from
// (passed by pointer into a Win32 create call, in a call this crate or a
// consumer makes under a `&self`/`&_` borrow) — no interior mutability, no
// thread-affine Win32 handle involved (unlike a `HANDLE`, a
// `LocalAlloc`-backed buffer has no thread-affinity requirement).
unsafe impl Send for OwnerOnlySecurityDescriptor {}
unsafe impl Sync for OwnerOnlySecurityDescriptor {}

impl OwnerOnlySecurityDescriptor {
    /// Builds the named-pipe descriptor: protected DACL with a single
    /// Generic-All ACE for the current process token's user SID
    /// (`D:P(A;;GA;;;<sid>)`).
    pub fn for_current_user() -> io::Result<Self> {
        Self::from_sddl(PIPE_SDDL)
    }

    fn from_sddl(template: &str) -> io::Result<Self> {
        let sid = current_user_sid_string()?;
        let sddl = template.replace("<sid>", &sid);
        let wide = to_wide_null(&sddl);

        let mut psd: *mut c_void = ptr::null_mut();
        // SAFETY: `wide` is a valid null-terminated UTF-16 string for the
        // duration of this call. `psd` is a valid out-param. On success
        // `psd` is heap-allocated by the OS (`LocalAlloc`) and owned by
        // this struct from here on — freed in `Drop`.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut psd,
                ptr::null_mut(),
            )
        };
        if ok == 0 || psd.is_null() {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            attrs: SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd,
                bInheritHandle: 0,
            },
        })
    }

    /// The raw `SECURITY_ATTRIBUTES` pointer for Win32 create calls.
    /// Returning a raw pointer from a safe fn is deliberate: dereferencing
    /// (and keeping the borrow alive across the call) stays the
    /// consumer's `unsafe` obligation. Read only: neither the structure nor
    /// the descriptor behind it may be modified.
    pub fn as_security_attributes(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attrs
    }
}

impl Drop for OwnerOnlySecurityDescriptor {
    fn drop(&mut self) {
        if !self.attrs.lpSecurityDescriptor.is_null() {
            // SAFETY: `lpSecurityDescriptor` was allocated by
            // `ConvertStringSecurityDescriptorToSecurityDescriptorW`
            // (which uses `LocalAlloc` internally per its own documented
            // contract) and is freed exactly once, here, when this — its
            // sole owner — is dropped.
            unsafe {
                LocalFree(self.attrs.lpSecurityDescriptor);
            }
        }
    }
}

/// Test support (compiled ONLY for this crate's tests): rewrites `path`'s
/// DACL to the SAME single owner ACE but UNPROTECTED — the exact
/// `D:(A;OICI;FA;;;<current-user-sid>)` of [`create_private_dir`] minus
/// the `P` flag — so a rejection from [`verify_private_dir`] can only come
/// from the `SE_DACL_PROTECTED` control-word check. Owner and group are
/// left untouched (`DACL_SECURITY_INFORMATION` only).
#[cfg(all(windows, test))]
pub(crate) fn set_unprotected_owner_only_dacl_for_test(path: &Path) -> io::Result<()> {
    use windows_sys::Win32::Security::Authorization::{SetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    };

    let sid = current_user_sid_string()?;
    let sddl = "D:(A;OICI;FA;;;<sid>)".replace("<sid>", &sid);
    let sddl_wide = to_wide_null(&sddl);
    let mut psd: *mut c_void = ptr::null_mut();
    // SAFETY: `sddl_wide` is a valid null-terminated UTF-16 string for the
    // duration of this call; `psd` is a valid out-param. On success `psd`
    // is heap-allocated by the OS (`LocalAlloc`) and freed below on every
    // exit path.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_ptr(),
            SDDL_REVISION_1,
            &mut psd,
            ptr::null_mut(),
        )
    };
    if ok == 0 || psd.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut dacl_present: i32 = 0;
    let mut dacl_defaulted: i32 = 0;
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `psd` is the valid descriptor allocated above; the three
    // out-params are valid locals. On success `dacl` points INTO `psd` (no
    // separate allocation), so it stays valid until `psd` is freed below.
    let got = unsafe {
        GetSecurityDescriptorDacl(psd, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
    };
    if got == 0 || dacl_present == 0 || dacl.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: freeing the same `LocalAlloc`-backed descriptor exactly once.
        unsafe {
            LocalFree(psd);
        }
        return Err(error);
    }
    let path_wide = path_to_wide(path)?;
    // SAFETY: `path_wide` is a valid null-terminated UTF-16 path and `dacl`
    // a valid ACL living inside `psd`; `SetNamedSecurityInfoW` copies what
    // it needs and does not retain the pointer. Only the DACL is written
    // (owner/group params are null), with
    // `UNPROTECTED_DACL_SECURITY_INFORMATION` so inheritance stays enabled,
    // i.e. `SE_DACL_PROTECTED` ends up CLEAR.
    let error = unsafe {
        SetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl as *const ACL,
            ptr::null_mut(),
        )
    };
    // SAFETY: freeing the same `LocalAlloc`-backed descriptor exactly once.
    unsafe {
        LocalFree(psd);
    }
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    Ok(())
}

// ── Helpers ───────────────────────────────────────────────────────────

/// String-SID (`S-1-5-21-...`) of the current process token's user — the
/// Windows account this process runs as. Used as the sole principal in
/// every SDDL built here.
fn current_user_sid_string() -> io::Result<String> {
    with_process_token_user(|token_user| sid_to_string(token_user.User.Sid))
}

/// String form of a valid `sid`.
fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut sid_str_ptr: *mut u16 = ptr::null_mut();
    // SAFETY: the caller passes a valid PSID. On success the OS allocates
    // the string via `LocalAlloc`, freed just below.
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut sid_str_ptr) };
    if ok == 0 || sid_str_ptr.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `sid_str_ptr` is a valid null-terminated UTF-16 string
    // freshly returned by `ConvertSidToStringSidW`; the length scan and the
    // slice both stay inside it.
    let len = unsafe {
        let mut n = 0isize;
        while *sid_str_ptr.offset(n) != 0 {
            n += 1;
        }
        n as usize
    };
    let slice = unsafe { std::slice::from_raw_parts(sid_str_ptr, len) };
    let sid_string = String::from_utf16_lossy(slice);
    // SAFETY: freeing the same `LocalAlloc`-backed buffer exactly once.
    unsafe {
        LocalFree(sid_str_ptr as *mut c_void);
    }
    Ok(sid_string)
}

/// Opens the current process token, reads its `TOKEN_USER` and runs
/// `use_it` on it. The token handle is closed on every exit path.
fn with_process_token_user<T>(use_it: impl FnOnce(&TOKEN_USER) -> io::Result<T>) -> io::Result<T> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle that needs no
    // closing. `OpenProcessToken` writes a real, owned handle into
    // `token` on success, closed below before returning.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        // First call to learn the required buffer size.
        let mut needed: u32 = 0;
        // SAFETY: null buffer + 0 length is the documented way to query
        // the required size; `GetTokenInformation` writes it to `needed`
        // and returns an expected `ERROR_INSUFFICIENT_BUFFER` failure.
        unsafe {
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let last_err = io::Error::last_os_error();
        if last_err.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(last_err);
        }

        // `u64` storage aligns `TOKEN_USER`.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        let mut actual: u32 = 0;
        // SAFETY: `buffer` is `needed` bytes, matching what the prior
        // call reported as required for a `TOKEN_USER` at this token.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut actual,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `buffer` was just filled by `GetTokenInformation` with
        // a `TOKEN_USER` — `TOKEN_USER.User.Sid` is a valid `PSID` for
        // the lifetime of `buffer` (it points INTO `buffer`, not to a
        // separate allocation).
        let token_user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
        use_it(token_user)
    })();
    // SAFETY: `token` is a real, owned handle opened above — closed
    // exactly once, on every exit path (success or error) of this
    // function.
    unsafe {
        CloseHandle(token);
    }
    result
}

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 (with terminating NUL) of EXACTLY the path Rust inspected via
/// `symlink_metadata` — encoded losslessly from the `OsStr`, never through
/// `to_string_lossy`. Fails with [`io::ErrorKind::InvalidInput`] on
/// interior NULs, which Win32 would silently truncate.
fn path_to_wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains an interior NUL",
        ));
    }
    wide.push(0);
    Ok(wide)
}

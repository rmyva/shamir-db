//! Windows: the rights cannot be given up, so what a command works through
//! must hold no reparse point and stay in place, and a directory it swaps in
//! or creates must lie where no other account can write.

use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, GetTokenInformation, TokenUser,
    ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PSID, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::access::{has_entries, AccessError, DataUse, OfflineAccess};
use crate::audit_appender::is_reserved_audit_name;
use crate::superuser_recovery::process_is_privileged;

/// SYSTEM, Administrators and TrustedInstaller; `CREATOR OWNER` and
/// `OWNER RIGHTS` stand for an owner that is checked separately.
const TRUSTED: [&str; 5] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    "S-1-3-0",
    "S-1-3-4",
];
/// Add, change or delete entries and attributes, `DELETE`, `WRITE_DAC`,
/// `WRITE_OWNER` and the generic write and all bits.
const WRITING: u32 = 0x0000_0156 | 0x000d_0000 | 0x5000_0000;
const ALLOW: u8 = 0;
const ALLOW_CALLBACK: u8 = 9;

/// The stores that are pinned at every depth.
const STORES: [&str; 2] = ["users", "server_meta"];

pub(super) fn enter(data_use: DataUse<'_>) -> Result<OfflineAccess, AccessError> {
    enter_as(data_use, process_is_privileged())
}

/// The recovery is checked whatever `privileged` says; other commands only
/// when they run with rights the data's owner does not have.
pub(super) fn enter_as(
    data_use: DataUse<'_>,
    privileged: bool,
) -> Result<OfflineAccess, AccessError> {
    let mut access = OfflineAccess::default();
    match data_use {
        DataUse::Existing(data_dir) => {
            let root = resolve(data_dir)?;
            server_data(data_dir, &root, &mut access._held)?;
            access.path = Some(root);
        }
        _ if !privileged => {}
        DataUse::Inside(data_dir) => access.path = Some(inside(data_dir, &mut access._held)?),
        DataUse::Create(target) if has_entries(target) => {
            let root = inside(target, &mut access._held)?;
            protected_parent(&root, &mut access._held)?;
            access.path = Some(root);
        }
        DataUse::Create(target) | DataUse::Replace(target) => {
            let target = resolve(target)?;
            refuse_if_reparse(&target)?;
            protected_parent(&target, &mut access._held)?;
            access.inherits_parent = true;
            access.path = Some(target);
        }
    }
    Ok(access)
}

pub(super) fn guard_output(access: &mut OfflineAccess, output: &Path) -> Result<(), AccessError> {
    guard_output_as(access, output, process_is_privileged())
}

/// An elevated command creates its output only below directories no other
/// account can write into: no junction can be planted there.
pub(super) fn guard_output_as(
    access: &mut OfflineAccess,
    output: &Path,
    privileged: bool,
) -> Result<(), AccessError> {
    if !privileged {
        return Ok(());
    }
    let output = resolve(output)?;
    refuse_if_reparse(&output)?;
    // The destination itself if it is there, else what it will be made in.
    let directory = output
        .ancestors()
        .find(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()))
        .ok_or_else(|| AccessError::NoServerData(output.clone()))?;
    protect(&output, directory, &mut access._held)?;
    access.output = Some(output);
    Ok(())
}

/// `path` with the directories above it resolved, once. Its own name is left
/// as it is, to be refused if it is a reparse point.
fn resolve(path: &Path) -> Result<PathBuf, AccessError> {
    let absolute = std::path::absolute(path).map_err(denied(path))?;
    let mut existing = absolute.as_path();
    let mut names = Vec::new();
    while let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) {
        names.push(name);
        existing = parent;
        if fs::symlink_metadata(existing).is_ok() {
            break;
        }
    }
    let mut resolved = simplified(fs::canonicalize(existing).map_err(denied(existing))?);
    resolved.extend(names.into_iter().rev());
    Ok(resolved)
}

/// `C:\..` for `\\?\C:\..`: commands join names with `/`, which a verbatim
/// path does not take.
fn simplified(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// What the recovery writes through, below the resolved `root` of `named`.
fn server_data(named: &Path, root: &Path, held: &mut Vec<File>) -> Result<(), AccessError> {
    refuse_if_reparse(root)?;
    held.push(pin(named, root)?);
    for name in STORES {
        pin_tree(named, &root.join(name), held)?;
    }
    let checkpoint = root.join("audit_checkpoint");
    if fs::symlink_metadata(&checkpoint).is_ok() {
        pin_tree(named, &checkpoint, held)?;
    }
    for entry in fs::read_dir(root).map_err(denied(root))? {
        let entry = entry.map_err(denied(root))?;
        let name = entry.file_name();
        if name == ".shamir.lock" || is_reserved_audit_name(&name) {
            refuse_if_reparse(&entry.path())?;
        }
    }
    Ok(())
}

/// For a command that works in `data_dir`, which may not exist yet.
fn inside(data_dir: &Path, held: &mut Vec<File>) -> Result<PathBuf, AccessError> {
    let root = resolve(data_dir)?;
    refuse_if_reparse(&root)?;
    if fs::symlink_metadata(&root).is_ok() {
        held.push(pin(&root, &root)?);
        whole(&root, held)?;
    } else {
        // Creating it follows whatever another account plants meanwhile.
        protected_parent(&root, held)?;
    }
    Ok(root)
}

/// Holds the nearest existing directory above `target`, which no other
/// account may write into.
fn protected_parent(target: &Path, held: &mut Vec<File>) -> Result<(), AccessError> {
    let parent = target
        .ancestors()
        .skip(1)
        .find(|path| fs::symlink_metadata(path).is_ok())
        .ok_or_else(|| AccessError::NoServerData(target.to_path_buf()))?;
    protect(target, parent, held)
}

/// Holds `directory` and refuses it if another account may write into it.
fn protect(named: &Path, directory: &Path, held: &mut Vec<File>) -> Result<(), AccessError> {
    held.push(pin(named, directory)?);
    if writable_by_others(directory).map_err(denied(directory))? {
        return Err(AccessError::Writable(directory.to_path_buf()));
    }
    Ok(())
}

/// Every entry below `data_dir`, which may not exist yet.
fn whole(data_dir: &Path, held: &mut Vec<File>) -> Result<(), AccessError> {
    let entries = match fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(AccessError::Access(data_dir.to_path_buf(), e)),
    };
    for entry in entries {
        let entry = entry.map_err(denied(data_dir))?;
        let path = entry.path();
        let meta = entry.metadata().map_err(denied(&path))?;
        if is_reparse(meta.file_attributes()) {
            return Err(AccessError::Link(path));
        }
        if !meta.is_dir() {
            continue;
        }
        if STORES.iter().any(|store| entry.file_name() == *store) {
            pin_tree(data_dir, &path, held)?;
        } else {
            walk(&path)?;
        }
    }
    Ok(())
}

fn walk(dir: &Path) -> Result<(), AccessError> {
    for entry in fs::read_dir(dir).map_err(denied(dir))? {
        let entry = entry.map_err(denied(dir))?;
        let path = entry.path();
        let meta = entry.metadata().map_err(denied(&path))?;
        if is_reparse(meta.file_attributes()) {
            return Err(AccessError::Link(path));
        }
        if meta.is_dir() {
            walk(&path)?;
        }
    }
    Ok(())
}

/// Opens the directory `dir` so that it cannot be renamed away or replaced,
/// refusing a reparse point.
fn pin(data_dir: &Path, dir: &Path) -> Result<File, AccessError> {
    let failed = |e: io::Error| match e.kind() {
        ErrorKind::NotFound => AccessError::NoServerData(data_dir.to_path_buf()),
        _ => AccessError::Access(dir.to_path_buf(), e),
    };
    let handle = OpenOptions::new()
        .read(true)
        // No delete sharing.
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)
        .map_err(failed)?;
    let meta = handle.metadata().map_err(failed)?;
    if is_reparse(meta.file_attributes()) {
        return Err(AccessError::Link(dir.to_path_buf()));
    }
    if !meta.is_dir() {
        return Err(AccessError::NoServerData(data_dir.to_path_buf()));
    }
    Ok(handle)
}

/// [`pin`]s `dir` and every directory below it; a directory is pinned before
/// it is listed.
fn pin_tree(data_dir: &Path, dir: &Path, held: &mut Vec<File>) -> Result<(), AccessError> {
    held.push(pin(data_dir, dir)?);
    for entry in fs::read_dir(dir).map_err(denied(dir))? {
        let entry = entry.map_err(denied(dir))?;
        let path = entry.path();
        let meta = entry.metadata().map_err(denied(&path))?;
        if is_reparse(meta.file_attributes()) {
            return Err(AccessError::Link(path));
        }
        if meta.is_dir() {
            pin_tree(data_dir, &path, held)?;
        }
    }
    Ok(())
}

/// Whether an account other than this one and the [`TRUSTED`] owns `dir` or
/// may write into it, by an entry for itself or for what is created there.
fn writable_by_others(dir: &Path) -> io::Result<bool> {
    let me = current_user()?;
    let trusted = |sid: &str| sid == me || TRUSTED.contains(&sid);
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut owner: PSID = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: *mut c_void = ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated and the out params are valid pointers.
    // On success `descriptor` is owned here and freed below on every path.
    let error = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let judged = (|| {
        // A NULL DACL grants everyone.
        if owner.is_null() || dacl.is_null() || !trusted(&sid_string(owner)?) {
            return Ok(true);
        }
        let mut size = ACL_SIZE_INFORMATION {
            AceCount: 0,
            AclBytesInUse: 0,
            AclBytesFree: 0,
        };
        // SAFETY: `dacl` is a valid ACL of the live descriptor; `size` is the
        // matching out-buffer with its length.
        let ok = unsafe {
            GetAclInformation(
                dacl,
                &mut size as *mut ACL_SIZE_INFORMATION as *mut c_void,
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        for index in 0..size.AceCount {
            let mut ace: *mut ACCESS_ALLOWED_ACE = ptr::null_mut();
            // SAFETY: `index` is below the ACE count of the valid `dacl`.
            if unsafe { GetAce(dacl, index, &mut ace as *mut _ as *mut *mut c_void) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `ace` points at an ACE inside the ACL; every ACE starts
            // with the header, and the allow layouts read here share it.
            let (kind, mask) = unsafe { ((*ace).Header.AceType, (*ace).Mask) };
            if !matches!(kind, ALLOW | ALLOW_CALLBACK) || mask & WRITING == 0 {
                continue;
            }
            // The SID runs past the struct: no reference to it is made.
            // SAFETY: as above.
            let sid = unsafe { ptr::addr_of!((*ace).SidStart) } as PSID;
            if !trusted(&sid_string(sid)?) {
                return Ok(true);
            }
        }
        Ok(false)
    })();
    // SAFETY: allocated by `GetNamedSecurityInfoW`, freed exactly once;
    // `owner` and `dacl` point into it and are not used afterwards.
    unsafe {
        LocalFree(descriptor);
    }
    judged
}

/// The SID of the account this process runs as.
fn current_user() -> io::Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo handle needs no closing; `token` is a valid out param.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // `u64` storage aligns `TOKEN_USER`; it and the largest SID fit.
    let mut buffer = [0u64; 32];
    let mut length = 0;
    // SAFETY: `buffer` is writable for the length given.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer) as u32,
            &mut length,
        )
    };
    let failed = io::Error::last_os_error();
    // SAFETY: `token` was opened above and is closed once.
    unsafe {
        CloseHandle(token);
    }
    if ok == 0 {
        return Err(failed);
    }
    // SAFETY: the call filled `buffer` with a `TOKEN_USER` whose SID lies in
    // the same buffer.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    sid_string(user.User.Sid)
}

/// The text form of the valid `sid`.
fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: the caller passes a valid SID; `text` is a valid out param.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut length = 0;
    // SAFETY: the OS returned a NUL-terminated string.
    while unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: `length` units precede the terminator.
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    // SAFETY: allocated by the call above with `LocalAlloc`, freed once.
    unsafe {
        LocalFree(text.cast());
    }
    Ok(sid)
}

/// Refuses the entry `path` if it is a reparse point; it need not exist.
fn refuse_if_reparse(path: &Path) -> Result<(), AccessError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_reparse(meta.file_attributes()) => {
            Err(AccessError::Link(path.to_path_buf()))
        }
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(AccessError::Access(path.to_path_buf(), e))
        }
        _ => Ok(()),
    }
}

fn is_reparse(attributes: u32) -> bool {
    attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn denied(path: &Path) -> impl FnOnce(io::Error) -> AccessError + '_ {
    move |e| AccessError::Access(path.to_path_buf(), e)
}

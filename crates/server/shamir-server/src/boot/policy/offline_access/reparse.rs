//! Windows: the rights cannot be given up, so what a command works through
//! must hold no reparse point and stay in place, and a directory it swaps in
//! or creates must lie where no other account can write.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use shamir_private_dir::{current_user, path_access, EntryKind, ObjectAccess};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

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
    Ok(writable(&path_access(dir)?, &me))
}

/// The judgement of [`writable_by_others`]; an entry of an unknown type
/// counts as write access.
pub(super) fn writable(access: &ObjectAccess, me: &str) -> bool {
    let trusted = |sid: &str| sid == me || TRUSTED.contains(&sid);
    if !access.owner.as_deref().is_some_and(trusted) {
        return true;
    }
    // A NULL DACL grants everyone.
    let Some(entries) = &access.entries else {
        return true;
    };
    entries.iter().any(|ace| match ace.kind {
        EntryKind::Unknown => true,
        EntryKind::Deny => false,
        EntryKind::Allow | EntryKind::AllowCallback => {
            ace.mask & WRITING != 0 && !ace.sid.as_deref().is_some_and(trusted)
        }
    })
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

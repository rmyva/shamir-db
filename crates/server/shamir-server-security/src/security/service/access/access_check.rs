//! Refuses to install a service whose program or configuration can be changed
//! by someone who is not an administrator. The verdicts are pure functions of
//! the owner and access data; [`check_install_paths`] reads that data.

use std::path::{Path, PathBuf};

#[cfg(windows)]
use shamir_private_dir::{path_access, EntryKind, ObjectAccess};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// What an object is to the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The program or the configuration file.
    File,
    /// The folder of the program: a new file in it can be loaded as a library.
    ProgramDir,
    /// The folder of the configuration.
    ConfigDir,
    /// A folder higher up.
    Ancestor,
    /// The root of a volume, which cannot be renamed or removed.
    Root,
}

/// Why a Unix object is not safe, `None` when only root can change it.
pub fn unix_objection(uid: u32, gid: u32, mode: u32, role: Role) -> Option<String> {
    if uid != 0 {
        return Some(format!("is owned by uid {uid}, not by root"));
    }
    // In a sticky folder others cannot rename or remove what root owns.
    if matches!(role, Role::Ancestor | Role::Root) && mode & 0o1000 != 0 {
        return None;
    }
    // Group 0, and `admin` (80) on macOS, are administrators.
    let admin_group = gid == 0 || (cfg!(target_os = "macos") && gid == 80);
    if mode & 0o002 != 0 {
        Some(format!(
            "is writable by every user (mode {:o})",
            mode & 0o7777
        ))
    } else if mode & 0o020 != 0 && !admin_group {
        Some(format!(
            "is writable by group {gid} (mode {:o})",
            mode & 0o7777
        ))
    } else {
        None
    }
}

/// SYSTEM, the Administrators group and TrustedInstaller.
#[cfg(windows)]
const ADMINS: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];
/// `OWNER RIGHTS`: the owner is judged by itself.
#[cfg(windows)]
const OWNER_RIGHTS: &str = "S-1-3-4";
#[cfg(windows)]
const INHERIT_ONLY: u8 = 0x08;

/// Rights that let the holder replace what the service runs or reads.
#[cfg(windows)]
fn changing_mask(role: Role) -> u32 {
    const ADD: u32 = 0x2 | 0x4;
    const DELETE_CHILD: u32 = 0x40;
    const DELETE: u32 = 0x0001_0000;
    const WRITE_DAC_OWNER: u32 = 0x000c_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    let base = WRITE_DAC_OWNER | GENERIC_ALL;
    match role {
        Role::File => base | DELETE | ADD | GENERIC_WRITE,
        Role::ProgramDir => base | DELETE | DELETE_CHILD | ADD | GENERIC_WRITE,
        Role::ConfigDir | Role::Ancestor => base | DELETE | DELETE_CHILD,
        Role::Root => base | DELETE_CHILD,
    }
}

/// Why a Windows object is not safe, `None` when only administrators can
/// change it.
#[cfg(windows)]
pub fn windows_objection(access: &ObjectAccess, role: Role) -> Option<String> {
    let admin = |sid: &str| ADMINS.contains(&sid);
    match access.owner.as_deref() {
        Some(owner) if admin(owner) => {}
        owner => {
            return Some(format!(
                "is owned by {}, not by an administrator group or SYSTEM",
                owner.unwrap_or("nobody")
            ))
        }
    }
    let Some(entries) = &access.entries else {
        return Some("has no access list, so everyone can change it".to_string());
    };
    let mask = changing_mask(role);
    entries
        .iter()
        .filter(|ace| ace.flags & INHERIT_ONLY == 0 && ace.kind != EntryKind::Deny)
        .find(|ace| {
            ace.kind == EntryKind::Unknown
                || (ace.mask & mask != 0
                    && !ace
                        .sid
                        .as_deref()
                        .is_some_and(|sid| sid == OWNER_RIGHTS || admin(sid)))
        })
        .map(|ace| {
            format!(
                "can be changed by {}",
                ace.sid.as_deref().unwrap_or("an unreadable access entry")
            )
        })
}

#[cfg(unix)]
fn objection(path: &Path, role: Role) -> std::io::Result<Option<String>> {
    let meta = std::fs::metadata(path)?;
    Ok(unix_objection(meta.uid(), meta.gid(), meta.mode(), role))
}

#[cfg(windows)]
fn objection(path: &Path, role: Role) -> std::io::Result<Option<String>> {
    Ok(windows_objection(&path_access(path)?, role))
}

#[cfg(not(any(unix, windows)))]
fn objection(_path: &Path, _role: Role) -> std::io::Result<Option<String>> {
    Ok(None)
}

/// The file, its folder and every folder above, each with its role.
pub fn chain(file: &Path, parent_role: Role) -> Vec<(PathBuf, Role)> {
    file.ancestors()
        .enumerate()
        .filter(|(_, path)| !path.as_os_str().is_empty())
        .map(|(depth, path)| {
            let role = match depth {
                0 => Role::File,
                1 => parent_role,
                _ if path.parent().is_none() => Role::Root,
                _ => Role::Ancestor,
            };
            (path.to_path_buf(), role)
        })
        .collect()
}

/// `\\?\C:\x` as `C:\x`, so that one object is not listed twice.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

/// Checks `program` and `config` with their folders, both as written and with
/// links resolved. The error names every unsafe path and why.
pub fn check_install_paths(program: &Path, config: &Path) -> anyhow::Result<()> {
    let mut found: Vec<String> = Vec::new();
    for (file, parent_role) in [(program, Role::ProgramDir), (config, Role::ConfigDir)] {
        let resolved = std::fs::canonicalize(file)
            .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", file.display()))?;
        let resolved = without_verbatim_prefix(resolved);
        for (path, role) in chain(file, parent_role)
            .into_iter()
            .chain(chain(&resolved, parent_role))
        {
            let why = objection(&path, role)
                .map_err(|e| anyhow::anyhow!("cannot check {}: {e}", path.display()))?;
            if let Some(why) = why {
                let line = format!("  {} {why}", path.display());
                if !found.contains(&line) {
                    found.push(line);
                }
            }
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    anyhow::bail!(
        "service not installed: these can be changed by someone who is not an \
         administrator:\n{}\nPut the program and the configuration in folders only \
         administrators can change.",
        found.join("\n")
    )
}

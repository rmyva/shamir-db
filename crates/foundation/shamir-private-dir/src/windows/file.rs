//! Who can read or change one open file.

use std::fs::File;
use std::io;
use std::path::Path;

use super::{current_user, handle_access, EntryKind, ObjectAccess};

/// SYSTEM and the Administrators group: they can read any file anyway.
const TRUSTED: [&str; 2] = ["S-1-5-18", "S-1-5-32-544"];
/// `OWNER RIGHTS`: the owner, which is checked separately.
const OWNER_RIGHTS: &str = "S-1-3-4";
/// Read, write or append data, `WRITE_DAC`, `WRITE_OWNER` and the generic
/// read, write and all bits.
const EXPOSING: u32 = 0x0000_0007 | 0x000c_0000 | 0xd000_0000;
/// `INHERIT_ONLY_ACE`: the entry does not apply to this object.
const INHERIT_ONLY: u8 = 0x08;

/// `None` when only the current user, SYSTEM and Administrators can read or
/// change `file`; otherwise the commands that repair `path`, one per line.
pub fn private_file_repair(file: &File, path: &Path) -> io::Result<Option<String>> {
    let me = current_user()?;
    let judged = judge(&handle_access(file)?, &me);
    let shown = path.display();
    Ok(match judged {
        Verdict::Private => None,
        Verdict::Readable => Some(format!(
            "icacls \"{shown}\" /reset\nicacls \"{shown}\" /inheritance:r /grant:r \"*{me}:F\""
        )),
        Verdict::ForeignOwner => Some(format!(
            "takeown /f \"{shown}\"\nicacls \"{shown}\" /reset\n\
             icacls \"{shown}\" /inheritance:r /grant:r \"*{me}:F\""
        )),
    })
}

enum Verdict {
    Private,
    Readable,
    ForeignOwner,
}

fn judge(access: &ObjectAccess, me: &str) -> Verdict {
    let trusted = |sid: &str| sid == me || TRUSTED.contains(&sid);
    if !access.owner.as_deref().is_some_and(trusted) {
        return Verdict::ForeignOwner;
    }
    // A NULL DACL grants everyone.
    let Some(entries) = &access.entries else {
        return Verdict::Readable;
    };
    let exposed = entries.iter().any(|ace| {
        if ace.flags & INHERIT_ONLY != 0 || ace.kind == EntryKind::Deny {
            return false;
        }
        // Object and unknown ACE types do not belong on a file.
        if ace.kind == EntryKind::Unknown {
            return true;
        }
        ace.mask & EXPOSING != 0
            && !ace
                .sid
                .as_deref()
                .is_some_and(|sid| sid == OWNER_RIGHTS || trusted(sid))
    });
    if exposed {
        Verdict::Readable
    } else {
        Verdict::Private
    }
}

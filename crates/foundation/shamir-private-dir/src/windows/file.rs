//! Who can read or change one open file.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSID,
};

use super::{current_user_sid_string, sid_to_string};

/// SYSTEM and the Administrators group: they can read any file anyway.
const TRUSTED: [&str; 2] = ["S-1-5-18", "S-1-5-32-544"];
/// `OWNER RIGHTS`: the owner, which is checked separately.
const OWNER_RIGHTS: &str = "S-1-3-4";
/// Read, write or append data, `WRITE_DAC`, `WRITE_OWNER` and the generic
/// read, write and all bits.
const EXPOSING: u32 = 0x0000_0007 | 0x000c_0000 | 0xd000_0000;
/// `INHERIT_ONLY_ACE`: the entry does not apply to this object.
const INHERIT_ONLY: u8 = 0x08;
const ALLOW: u8 = 0;
const DENY: u8 = 1;
const ALLOW_CALLBACK: u8 = 9;
const DENY_CALLBACK: u8 = 10;

/// `None` when only the current user, SYSTEM and Administrators can read or
/// change `file`; otherwise the commands that repair `path`, one per line.
pub fn private_file_repair(file: &File, path: &Path) -> io::Result<Option<String>> {
    let me = current_user_sid_string()?;
    let mut owner: PSID = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: *mut c_void = ptr::null_mut();
    // SAFETY: the handle stays open for the borrow of `file`; the out params
    // are valid pointers. On success `descriptor` is owned here and freed
    // below on every path.
    let error = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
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
    let judged = judge(owner, dacl, &me);
    // SAFETY: allocated by `GetSecurityInfo`, freed exactly once; `owner` and
    // `dacl` point into it and are not used afterwards.
    unsafe {
        LocalFree(descriptor);
    }
    let shown = path.display();
    Ok(match judged? {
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

fn judge(owner: PSID, dacl: *mut ACL, me: &str) -> io::Result<Verdict> {
    if owner.is_null() {
        return Ok(Verdict::ForeignOwner);
    }
    let owner = sid_to_string(owner)?;
    if owner != me && !TRUSTED.contains(&owner.as_str()) {
        return Ok(Verdict::ForeignOwner);
    }
    // A NULL DACL grants everyone.
    if dacl.is_null() {
        return Ok(Verdict::Readable);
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
        // The SID runs past the struct: its address is taken from the raw
        // pointer, which keeps the provenance of the whole ACL.
        // SAFETY: `ace` points at an ACE inside the ACL.
        let sid = unsafe { ptr::addr_of!((*ace).SidStart) } as PSID;
        // SAFETY: every ACE starts with the header, and the allow layouts
        // read below share it.
        let ace = unsafe { &*ace };
        let kind = ace.Header.AceType;
        if ace.Header.AceFlags & INHERIT_ONLY != 0 || kind == DENY || kind == DENY_CALLBACK {
            continue;
        }
        // Object and unknown ACE types do not belong on a file.
        if kind != ALLOW && kind != ALLOW_CALLBACK {
            return Ok(Verdict::Readable);
        }
        if ace.Mask & EXPOSING == 0 {
            continue;
        }
        let sid = sid_to_string(sid)?;
        if sid != me && sid != OWNER_RIGHTS && !TRUSTED.contains(&sid.as_str()) {
            return Ok(Verdict::Readable);
        }
    }
    Ok(Verdict::Private)
}

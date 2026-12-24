//! Owner and access list of a file system object, read as plain data. The
//! callers decide what they accept.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, GetSecurityDescriptorControl, ACE_HEADER, ACL,
    ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSID,
    SE_DACL_PRESENT, SE_DACL_PROTECTED,
};

use super::{current_user_sid_string, path_to_wide, sid_to_string};

/// Header, access mask and the shortest SID.
const MIN_ENTRY_BYTES: usize = 16;

/// What an access entry does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Allow,
    AllowCallback,
    Deny,
    /// Any other type: its layout is not read, so a caller must refuse it.
    Unknown,
}

/// One entry of an access list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessEntry {
    pub kind: EntryKind,
    pub flags: u8,
    pub mask: u32,
    /// `None` for [`EntryKind::Unknown`].
    pub sid: Option<String>,
}

/// Owner and DACL of one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectAccess {
    pub owner: Option<String>,
    /// `SE_DACL_PRESENT`.
    pub present: bool,
    /// `SE_DACL_PROTECTED`: nothing is inherited.
    pub protected: bool,
    /// `None` for an absent or NULL DACL, which grants everyone.
    pub entries: Option<Vec<AccessEntry>>,
}

/// The SID of the account this process runs as, in its text form.
pub fn current_user() -> io::Result<String> {
    current_user_sid_string()
}

/// Owner and DACL of an open object (`READ_CONTROL` access).
pub fn handle_access(object: &impl AsRawHandle) -> io::Result<ObjectAccess> {
    let mut owner: PSID = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: *mut c_void = ptr::null_mut();
    // SAFETY: the handle stays open for the borrow of `object`; the out params
    // are valid pointers. On success `descriptor` is owned by `decode`.
    let error = unsafe {
        GetSecurityInfo(
            object.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    decode(error, owner, dacl, descriptor)
}

/// Owner and DACL of the object at `path`.
pub fn path_access(path: &Path) -> io::Result<ObjectAccess> {
    let wide = path_to_wide(path)?;
    let mut owner: PSID = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: *mut c_void = ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated and the out params are valid pointers.
    // On success `descriptor` is owned by `decode`.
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
    decode(error, owner, dacl, descriptor)
}

/// Copies what the query returned and frees its descriptor.
fn decode(
    error: u32,
    owner: PSID,
    dacl: *mut ACL,
    descriptor: *mut c_void,
) -> io::Result<ObjectAccess> {
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let decoded = (|| {
        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        // SAFETY: `descriptor` is the live descriptor of the successful query.
        if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let owner = if owner.is_null() {
            None
        } else {
            Some(sid_to_string(owner)?)
        };
        let present = control & SE_DACL_PRESENT != 0;
        let entries = if present && !dacl.is_null() {
            Some(entries(dacl)?)
        } else {
            None
        };
        Ok(ObjectAccess {
            owner,
            present,
            protected: control & SE_DACL_PROTECTED != 0,
            entries,
        })
    })();
    // SAFETY: allocated by the query with `LocalAlloc`, freed exactly once;
    // `owner` and `dacl` point into it and are not used afterwards.
    unsafe {
        LocalFree(descriptor);
    }
    decoded
}

/// The entries of the valid ACL `dacl`.
fn entries(dacl: *mut ACL) -> io::Result<Vec<AccessEntry>> {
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
    (0..size.AceCount).map(|index| entry(dacl, index)).collect()
}

fn entry(dacl: *mut ACL, index: u32) -> io::Result<AccessEntry> {
    let mut ace: *mut c_void = ptr::null_mut();
    // SAFETY: `index` is below the entry count of the valid `dacl`.
    if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let ace = ace as *const u8;
    // SAFETY: every entry of the ACL starts with the header.
    let header = unsafe { ptr::read_unaligned(ace as *const ACE_HEADER) };
    let kind = match header.AceType {
        0 => EntryKind::Allow,
        9 => EntryKind::AllowCallback,
        1 | 10 => EntryKind::Deny,
        _ => EntryKind::Unknown,
    };
    if kind == EntryKind::Unknown {
        return Ok(AccessEntry {
            kind,
            flags: header.AceFlags,
            mask: 0,
            sid: None,
        });
    }
    let malformed = || io::Error::new(io::ErrorKind::InvalidData, "malformed access entry");
    let length = usize::from(header.AceSize);
    if length < MIN_ENTRY_BYTES {
        return Err(malformed());
    }
    // These types share one layout: header, mask, SID.
    // SAFETY: `length` covers the mask and the start of the SID.
    let (mask, sid_revision, sub_authorities) = unsafe {
        (
            ptr::read_unaligned(ace.add(4) as *const u32),
            *ace.add(8),
            usize::from(*ace.add(9)),
        )
    };
    if sid_revision != 1 || 8 + 4 * sub_authorities > length - 8 {
        return Err(malformed());
    }
    // SAFETY: the whole SID lies inside the entry, as checked above.
    let sid = sid_to_string(unsafe { ace.add(8) } as PSID)?;
    Ok(AccessEntry {
        kind,
        flags: header.AceFlags,
        mask,
        sid: Some(sid),
    })
}

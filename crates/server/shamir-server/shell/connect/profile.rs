//! Strict, non-secret Ktav profiles. Profile handles are walked without
//! following links; the profile directory and leaf must be owner-private.

use std::net::Ipv6Addr;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use zeroize::Zeroizing;

#[cfg(unix)]
use rustix::fs::{fstat, openat, FileType, Mode, OFlags};
#[cfg(unix)]
use rustix::process::geteuid;
use std::io::Read;

use crate::shell::output::ShellError;

#[cfg(windows)]
use shamir_private_dir::{current_user, handle_access, EntryKind};
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileAttributeTagInfo, FileStandardInfo, GetFileInformationByHandleEx,
    FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_STANDARD_INFO, OPEN_EXISTING,
};

/// Profile fields are allowlisted and never carry secrets.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct Profile {
    /// Required. `host:port` for a TLS transport, pipe/socket path for IPC.
    pub(in crate::shell) address: String,
    /// Required. Transport and auth compatibility are checked before dialing.
    pub(in crate::shell) transport: String,
    /// Required for SCRAM only; printable and separator-free when present.
    pub(in crate::shell) username: Option<String>,
    /// Optional auth-key id for key login; 1..=64 ASCII alnum/`-`/`_`.
    pub(in crate::shell) kid: Option<String>,
    /// Captured `SHA256(server_pub_key)` hex pin, required for SCRAM.
    pub(in crate::shell) pin: Option<String>,
    /// Optional TLS SNI override, hostname form.
    pub(in crate::shell) sni: Option<String>,
    /// Optional routing database: plain, separator-free name — never a
    /// URL and never a header secret.
    pub(in crate::shell) database: Option<String>,
}

const PROFILE_SUFFIX: &str = ".ktav";

const MAX_NAME_LEN: usize = 64;
const MAX_ADDRESS_LEN: usize = 255;
const MAX_HOST_LEN: usize = 255;
const MAX_PROFILE_BYTES: usize = 16 * 1024;

/// Loads a profile by name from the verified default directory.
pub(in crate::shell) fn load(name: &str) -> Result<Profile, ShellError> {
    let root = profiles_root()?;
    load_from(&root, name)
}

/// Loads a profile from an explicit root with the same checks as [`load`].
pub(in crate::shell) fn load_from(root: &Path, name: &str) -> Result<Profile, ShellError> {
    validate_profile_name(name)?;
    let bytes = read_verified_profile(root, name)?;
    parse_profile(bytes)
}

/// Lists provisionable profile names (design §4.1 `profile list`); each
/// stem is accepted only after the same strict verification as [`load`].
pub(in crate::shell) fn list() -> Result<Vec<String>, ShellError> {
    let root = profiles_root()?;
    let mut names = Vec::new();
    for entry in verified_dir_names(&root)? {
        let Some(stem) = entry.strip_suffix(PROFILE_SUFFIX) else {
            continue;
        };
        if validate_profile_name(stem).is_err() {
            continue;
        }
        // Verify the leaf exactly as strictly as `load` before accepting
        // the stem; the bytes are dropped unread.
        read_verified_profile(&root, stem)?;
        names.push(stem.to_string());
    }
    names.sort();
    names.dedup();
    Ok(names)
}

/// Strict plain-name whitelist (also used for the routing-database
/// field): ASCII letters/digits/`-`/`_`, 1..[`MAX_NAME_LEN`] chars, no
/// leading `-`, no `.`/`..`, no Windows reserved device name.
fn validate_plain_name(name: &str) -> Result<(), ShellError> {
    if name.is_empty() {
        return Err(ShellError::Usage);
    }
    if name.len() > MAX_NAME_LEN {
        return Err(ShellError::Usage);
    }
    let mut chars = name.chars();
    if matches!(chars.next(), Some('-') | Some('.')) {
        return Err(ShellError::Usage);
    }
    if name == "." || name == ".." {
        return Err(ShellError::Usage);
    }
    for ch in name.chars() {
        if !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_') {
            return Err(ShellError::Usage);
        }
    }
    if windows_reserved_device_stem(name) {
        return Err(ShellError::Usage);
    }
    Ok(())
}

fn validate_profile_name(name: &str) -> Result<(), ShellError> {
    validate_plain_name(name)
}

/// Windows reserved device names (CreateFile semantics): the stem before
/// the first dot, case-insensitively. `CON.txt` is still reserved.
fn windows_reserved_device_stem(name: &str) -> bool {
    let stem = match name.split_once('.') {
        Some((stem, _)) => stem,
        None => name,
    };
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r))
}

/// The routing database is a plain name: separator-free, no URL or
/// header syntax, no whitespace or control bytes (design §3.2: "no URLs
/// and no auth-header secrets").
fn validate_database(name: &str) -> Result<(), ShellError> {
    validate_plain_name(name)
}

/// A scalar value must be nonempty, bounded, and free of control bytes:
/// a file-supplied string must never smuggle line breaks or terminal
/// escapes into output (design §6).
fn validate_scalar(value: &str, max: usize) -> Result<(), ShellError> {
    if value.is_empty() || value.len() > max {
        return Err(ShellError::InvalidProfile);
    }
    if value.chars().any(|ch| ch.is_control() || ch == '\u{7f}') {
        return Err(ShellError::InvalidProfile);
    }
    Ok(())
}

/// `sni`: hostname form — ASCII alphanumerics, `-`, `.`, no leading or
/// trailing dot or hyphen in any label.
fn validate_hostname(value: &str) -> Result<(), ShellError> {
    validate_scalar(value, MAX_HOST_LEN)?;
    if !value.is_ascii() {
        return Err(ShellError::InvalidProfile);
    }
    for label in value.split('.') {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(ShellError::InvalidProfile);
        }
    }
    Ok(())
}

/// Validate the loaded fields without assuming an authentication mode.
fn validate_fields(profile: &Profile) -> Result<(), ShellError> {
    validate_scalar(&profile.address, MAX_ADDRESS_LEN)?;
    validate_scalar(&profile.transport, MAX_NAME_LEN)?;
    if let Some(username) = profile.username.as_deref() {
        validate_scalar(username, MAX_NAME_LEN)?;
        if username
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | ':' | '@' | '"' | '\'') || ch.is_whitespace())
        {
            return Err(ShellError::InvalidProfile);
        }
    }
    if let Some(sni) = profile.sni.as_deref() {
        validate_hostname(sni)?;
    }
    if let Some(kid) = profile.kid.as_deref() {
        fields::validate_kid(kid)?;
    }
    if let Some(database) = profile.database.as_deref() {
        validate_database(database)?;
    }
    Ok(())
}

/// Transport classification shared by both authentication modes.
#[derive(Clone, Copy, Debug)]
pub(in crate::shell::connect) enum Transport {
    TlsTcp,
    Ipc,
    NativeWss,
    Quic,
    Plaintext,
}

impl Profile {
    pub(in crate::shell::connect) fn transport_kind(&self) -> Result<Transport, ShellError> {
        let name = self.transport.trim().to_ascii_lowercase();
        if name.contains("resume") {
            return Err(ShellError::Resume);
        }
        match name.as_str() {
            "plain" | "tcp-plain" | "http" | "ws" => Ok(Transport::Plaintext),
            "browser" | "browser-ws" | "browser-wss" | "browser-token" | "token-browser"
            | "http-login" => Err(ShellError::Deferred),
            "tls" | "tls-tcp" | "tcp-tls" => Ok(Transport::TlsTcp),
            "ipc" | "local" | "unix" | "pipe" => Ok(Transport::Ipc),
            "wss" | "native-wss" => Ok(Transport::NativeWss),
            "quic" => Ok(Transport::Quic),
            _ => Err(ShellError::Unsupported),
        }
    }
    /// Strict authority only: no URLs, credentials, or unbracketed IPv6.
    pub(in crate::shell::connect) fn tls_address(&self) -> Result<(String, u16), ShellError> {
        let address = self.address.trim();
        let (host, port) = if let Some(rest) = address.strip_prefix('[') {
            let (host, after) = rest.split_once(']').ok_or(ShellError::InvalidProfile)?;
            host.parse::<Ipv6Addr>()
                .map_err(|_| ShellError::InvalidProfile)?;
            (
                host,
                after.strip_prefix(':').ok_or(ShellError::InvalidProfile)?,
            )
        } else {
            let (host, port) = address.rsplit_once(':').ok_or(ShellError::InvalidProfile)?;
            validate_hostname(host)?;
            (host, port)
        };
        let port = port
            .parse::<u16>()
            .map_err(|_| ShellError::InvalidProfile)?;
        if port == 0 {
            return Err(ShellError::InvalidProfile);
        }
        Ok((host.to_owned(), port))
    }
}
/// Parse verified bytes, collapsing parser failures without exposing input.
fn parse_profile(bytes: Zeroizing<Vec<u8>>) -> Result<Profile, ShellError> {
    let text = std::str::from_utf8(&bytes).map_err(|_| ShellError::InvalidProfile)?;
    if let Some(field) = fields::obsolete_field(text) {
        return Err(ShellError::ObsoleteProfileField(field));
    }
    let profile: Profile = ktav::from_str(text).map_err(|_| ShellError::InvalidProfile)?;
    validate_fields(&profile)?;
    Ok(profile)
}

#[cfg(unix)]
fn profiles_root() -> Result<PathBuf, ShellError> {
    const RELATIVE: &str = "shamir-shell/profiles";
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(xdg) => {
            let xdg = PathBuf::from(xdg);
            if !xdg.is_absolute() {
                return Err(ShellError::Usage);
            }
            xdg
        }
        None => {
            let home = std::env::var_os("HOME").ok_or(ShellError::Usage)?;
            let home = PathBuf::from(home);
            if !home.is_absolute() {
                return Err(ShellError::Usage);
            }
            home.join(".config")
        }
    };
    Ok(base.join(RELATIVE))
}

#[cfg(windows)]
fn profiles_root() -> Result<PathBuf, ShellError> {
    const RELATIVE: &str = r"ShamirDB\shell\profiles";
    let base = std::env::var_os("LOCALAPPDATA").ok_or(ShellError::Usage)?;
    let base = PathBuf::from(base);
    if !base.is_absolute() {
        return Err(ShellError::Usage);
    }
    Ok(base.join(RELATIVE))
}

fn profile_file_name(name: &str) -> String {
    let mut file = String::with_capacity(name.len() + PROFILE_SUFFIX.len());
    file.push_str(name);
    file.push_str(PROFILE_SUFFIX);
    file
}

/// Bounded whole-file read through std `File` with a hard
/// [`MAX_PROFILE_BYTES`] cap.
fn read_bounded(mut file: std::fs::File) -> Result<Zeroizing<Vec<u8>>, ShellError> {
    // Preallocated to the hard cap; both buffers are [`Zeroizing`] so
    // plaintext never lingers in untracked bytes.
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_PROFILE_BYTES));
    let mut scratch = Zeroizing::new([0u8; 4096]);
    loop {
        let read = file
            .read(&mut scratch[..])
            .map_err(|_| ShellError::InvalidProfile)?;
        if read == 0 {
            break;
        }
        if bytes.len() + read > MAX_PROFILE_BYTES {
            return Err(ShellError::InvalidProfile);
        }
        bytes.extend_from_slice(&scratch[..read]);
    }
    Ok(bytes)
}

/// Strict fd-relative `Normal`-only component list of an absolute path.
#[cfg(unix)]
fn unix_components(root: &Path) -> Result<Vec<String>, ShellError> {
    let mut out = Vec::new();
    for component in root.components() {
        match component {
            Component::Normal(part) => {
                let name = part.to_str().ok_or(ShellError::InsecureProfile)?;
                out.push(name.to_string());
            }
            Component::RootDir => {}
            _ => return Err(ShellError::InsecureProfile),
        }
    }
    if out.is_empty() {
        return Err(ShellError::InsecureProfile);
    }
    Ok(out)
}

/// Opens the profiles directory through a fail-closed `openat` handle
/// chain; only the FINAL directory must be euid-owned `0700` (shared
/// parents are not owner-checked), and `verify_private_dir` re-checks
/// it by path afterwards.
#[cfg(unix)]
fn open_verified_dir(root: &Path) -> Result<std::os::fd::OwnedFd, ShellError> {
    // `load_from` accepts an explicit root (scripted entry point): a
    // relative root would resolve against the process CWD, so refuse it.
    if !root.is_absolute() {
        return Err(ShellError::InsecureProfile);
    }
    // NOTE: `Mode` bitflag `BitOr` is not `const`, so the mask is built
    // in an ordinary expression instead of a `const` item.
    let dir_mode = Mode::RUSR | Mode::WUSR | Mode::XUSR;
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let euid = geteuid().as_raw();
    let components = unix_components(root)?;
    let last = components.len() - 1;
    let mut fd = openat(rustix::fs::CWD, "/", dir_flags, Mode::empty())
        .map_err(|_| ShellError::InsecureProfile)?;
    for (index, component) in components.iter().enumerate() {
        fd = openat(&fd, component.as_str(), dir_flags, Mode::empty())
            .map_err(|_| ShellError::InsecureProfile)?;
        let stat = fstat(&fd).map_err(|_| ShellError::InsecureProfile)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(ShellError::InsecureProfile);
        }
        if index == last && (stat.st_uid != euid || Mode::from_raw_mode(stat.st_mode) != dir_mode) {
            return Err(ShellError::InsecureProfile);
        }
    }
    shamir_private_dir::verify_private_dir(root).map_err(|_| ShellError::InsecureProfile)?;
    Ok(fd)
}

/// Reads `root/NAME.ktav` through a fail-closed handle chain; the leaf
/// must be a regular, euid-owned `0600` file with hardlink count 1.
#[cfg(unix)]
fn read_verified_profile(root: &Path, name: &str) -> Result<Zeroizing<Vec<u8>>, ShellError> {
    let file_mode = Mode::RUSR | Mode::WUSR;

    let dir_fd = open_verified_dir(root)?;
    let leaf_flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let fd = openat(
        &dir_fd,
        profile_file_name(name).as_str(),
        leaf_flags,
        Mode::empty(),
    )
    .map_err(|_| ShellError::InsecureProfile)?;
    drop(dir_fd);
    let stat = fstat(&fd).map_err(|_| ShellError::InsecureProfile)?;
    let euid = geteuid().as_raw();
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != euid
        || Mode::from_raw_mode(stat.st_mode) != file_mode
        || stat.st_nlink != 1
    {
        return Err(ShellError::InsecureProfile);
    }
    // The verified leaf handle is the ONLY channel to the file contents:
    // it was opened through the nofollow chain above and never leaves
    // this function until the read completes.
    let file = std::fs::File::from(fd);
    read_bounded(file)
}

/// Verified directory listing (Unix) via rustix `Dir::read` (rustix 1.1.6
/// also implements `Iterator for Dir` as `next` calling `Self::read` on
/// both the linux_raw and libc backends; iterating directly is equivalent).
#[cfg(unix)]
fn verified_dir_names(root: &Path) -> Result<Vec<String>, ShellError> {
    let fd = open_verified_dir(root)?;
    let dir = rustix::fs::Dir::new(fd).map_err(|_| ShellError::InsecureProfile)?;
    let mut names = Vec::new();
    for entry in dir {
        let entry = entry.map_err(|_| ShellError::InsecureProfile)?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| ShellError::InsecureProfile)?;
        if name != "." && name != ".." {
            names.push(name.to_string());
        }
    }
    Ok(names)
}

// ── Platform: verified open + bounded read (Windows) ────────────────

/// RAII owner of a Win32 `HANDLE`; closed exactly once on every path.
#[cfg(windows)]
struct OwnedHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl AsRawHandle for OwnedHandle {
    fn as_raw_handle(&self) -> RawHandle {
        self.0
    }
}

#[cfg(windows)]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a Win32 handle opened by `CreateFileW` and
        // owned exclusively by this struct; `CloseHandle` is its
        // documented destructor and is called exactly once here.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// `READ_CONTROL` (`0x00020000`): right to read the security descriptor.
/// Defined locally (like the helper crate defines `FILE_ALL_ACCESS`) to
/// avoid pulling a whole feature for one constant.
#[cfg(windows)]
const READ_CONTROL: u32 = 0x0002_0000;
/// `FILE_GENERIC_READ` (`0x00120089`).
#[cfg(windows)]
const FILE_GENERIC_READ: u32 = 0x0012_0089;
/// `FILE_ALL_ACCESS` = `STANDARD_RIGHTS_REQUIRED | SYNCHRONIZE`.
#[cfg(windows)]
const FILE_ALL_ACCESS: u32 = 0x001f_01ff;
/// `OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE` (`0x03`): the flag set a
/// protected profile-directory ACE is provisioned with.
#[cfg(windows)]
const DIRECTORY_ACE_FLAGS: u8 = (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) as u8;
/// `OBJECT_INHERIT_ACE` (`0x1`), defined locally like the other masks.
#[cfg(windows)]
const OBJECT_INHERIT_ACE: u32 = 0x1;
/// `CONTAINER_INHERIT_ACE` (`0x2`), defined locally like the other masks.
#[cfg(windows)]
const CONTAINER_INHERIT_ACE: u32 = 0x2;
/// `FILE_ATTRIBUTE_REPARSE_POINT` (`0x0400`).
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
/// `GENERIC_ALL` (`0x10000000`): the generic-map form a fixture may use.
#[cfg(windows)]
const GENERIC_ALL: u32 = 0x1000_0000;

#[cfg(windows)]
fn wide_path(path: &Path) -> Result<Vec<u16>, ShellError> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(ShellError::InsecureProfile);
    }
    wide.push(0);
    Ok(wide)
}

/// Opens `path` with reparse following disabled and no write/delete sharing.
///
/// `FILE_FLAG_OPEN_REPARSE_POINT` plus `FILE_FLAG_BACKUP_SEMANTICS` pin the
/// opened object for the checks and the read that follow.
#[cfg(windows)]
fn open_pinned(path: &Path, desired_access: u32) -> Result<OwnedHandle, ShellError> {
    let wide = wide_path(path)?;
    // SAFETY: `wide` is a valid null-terminated UTF-16 path for the call;
    // no security attributes, no template. The returned handle (or
    // `INVALID_HANDLE_VALUE`) is owned by the caller from this point.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            desired_access,
            FILE_SHARE_READ, // write/delete sharing refused: object pinned
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(ShellError::InvalidProfile);
    }
    Ok(OwnedHandle(handle))
}

/// Handle-bound attributes: no reparse point, hardlink count 1, and the
/// expected directory/file kind.
#[cfg(windows)]
fn check_handle_attributes(
    handle: windows_sys::Win32::Foundation::HANDLE,
    expect_directory: bool,
) -> Result<(), ShellError> {
    let mut standard = FILE_STANDARD_INFO {
        AllocationSize: 0,
        EndOfFile: 0,
        NumberOfLinks: 0,
        DeletePending: false,
        Directory: false,
    };
    // SAFETY: `standard` is a valid, correctly sized out-buffer for
    // `FileStandardInfo`; the call only writes it.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileStandardInfo,
            &mut standard as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(ShellError::InsecureProfile);
    }
    // The hardlink-count-1 pin applies to files only; a directory on
    // NTFS legitimately reports more than one link.
    if !expect_directory && standard.NumberOfLinks != 1 {
        return Err(ShellError::InsecureProfile);
    }
    if standard.Directory != expect_directory {
        return Err(ShellError::InsecureProfile);
    }
    let mut tag = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    // SAFETY: `tag` is a valid, correctly sized out-buffer for
    // `FileAttributeTagInfo`; the call only writes it.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            &mut tag as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(ShellError::InsecureProfile);
    }
    if tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(ShellError::InsecureProfile);
    }
    Ok(())
}

/// Verifies the handle's DACL: the owner must be the current user's SID
/// and the DACL must be protected, present, non-null, with exactly one
/// allow ACE for the current user. `dir_form` (FINAL directory)
/// requires `FILE_ALL_ACCESS` with `OBJECT_INHERIT_ACE |
/// CONTAINER_INHERIT_ACE`; `!dir_form` (leaf FILE) requires an explicitly
/// provisioned ACE with EXACTLY zero flags and mask `FILE_ALL_ACCESS` or
/// `GENERIC_ALL`. Ancestors are attribute-checked only (shared Windows
/// prefixes are not owner-checked here).
#[cfg(windows)]
fn check_owner_only_dacl(handle: &OwnedHandle, dir_form: bool) -> Result<(), ShellError> {
    let me = current_user().map_err(|_| ShellError::InsecureProfile)?;
    let access = handle_access(handle).map_err(|_| ShellError::InsecureProfile)?;
    if access.owner.as_deref() != Some(me.as_str()) || !access.protected {
        return Err(ShellError::InsecureProfile);
    }
    let Some([ace]) = access.entries.as_deref() else {
        return Err(ShellError::InsecureProfile);
    };
    let (flags_ok, mask_ok) = if dir_form {
        (
            ace.flags == DIRECTORY_ACE_FLAGS,
            ace.mask == FILE_ALL_ACCESS,
        )
    } else {
        // A file ACE propagates nowhere and is not an inherited copy.
        (
            ace.flags == 0,
            ace.mask == FILE_ALL_ACCESS || ace.mask == GENERIC_ALL,
        )
    };
    if ace.kind != EntryKind::Allow || !flags_ok || !mask_ok || ace.sid.as_deref() != Some(&me) {
        return Err(ShellError::InsecureProfile);
    }
    Ok(())
}

/// Walks the verified ancestor chain (Windows, shared by the file and
/// listing paths): every prefix is opened handle-bound, attribute-checked
/// and retained; the design's `verify_private_dir` re-checks the profile
/// directory (last prefix) by path.
#[cfg(windows)]
fn walk_verified_ancestors(root: &Path) -> Result<Vec<OwnedHandle>, ShellError> {
    if !root.is_absolute() {
        return Err(ShellError::InsecureProfile);
    }
    let mut prefixes: Vec<PathBuf> = Vec::new();
    let mut current = PathBuf::new();
    for component in root.components() {
        match component {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            Component::RootDir => current.push(std::path::MAIN_SEPARATOR_STR),
            Component::Normal(part) => {
                current.push(part);
                prefixes.push(current.clone());
            }
            _ => {
                return Err(ShellError::InsecureProfile);
            }
        }
    }
    if prefixes.is_empty() {
        return Err(ShellError::InsecureProfile);
    }
    let mut handles: Vec<OwnedHandle> = Vec::new();
    for (index, prefix) in prefixes.iter().enumerate() {
        let handle = open_pinned(prefix, READ_CONTROL)?;
        check_handle_attributes(handle.0, true)?;
        let last = index == prefixes.len() - 1;
        // ONLY the FINAL directory is owner-DACL-checked (shared
        // ancestors legitimately carry inherited DACLs); it uses the
        // designed protected-directory form on the SAME pinned handle
        // (READ_CONTROL was already requested), then is re-checked by
        // `verify_private_dir` by path.
        if last {
            check_owner_only_dacl(&handle, true)?;
        }
        handles.push(handle);
        if last {
            shamir_private_dir::verify_private_dir(prefix)
                .map_err(|_| ShellError::InsecureProfile)?;
        }
    }
    Ok(handles)
}

/// Reads `root\NAME.ktav` through a fail-closed verified walk: pinned
/// ancestors under protected owner-only DACLs, a leaf regular file owned
/// by the current user under the same DACL, hardlink count 1, bounded
/// read.
#[cfg(windows)]
fn read_verified_profile(root: &Path, name: &str) -> Result<Zeroizing<Vec<u8>>, ShellError> {
    let file_name = profile_file_name(name);
    let mut current = root.to_path_buf();
    current.push(&file_name);
    let leaf_path = current;

    let handles = walk_verified_ancestors(root)?;
    // Leaf: READ_CONTROL for the ACL check plus generic read for the data.
    let leaf = open_pinned(&leaf_path, READ_CONTROL | FILE_GENERIC_READ)?;
    check_handle_attributes(leaf.0, false)?;
    // The ACL is verified on the SAME handle the read uses, so the
    // descriptor that was checked is the object that is read. The leaf is
    // a FILE: `dir_form = false` (explicit ACE, exactly zero flags, mask
    // `FILE_ALL_ACCESS`/`GENERIC_ALL`, protected DACL), never the
    // directory OICI form.
    check_owner_only_dacl(&leaf, false)?;

    // Hand the raw handle to a std `File` for the common bounded read;
    // our RAII wrapper's Drop is disengaged so the handle closes exactly
    // once (when the `File` drops).
    let raw = leaf.0;
    std::mem::forget(leaf);
    drop(handles);
    // SAFETY: `raw` is the exclusive, still-open Win32 handle pinned by
    // `leaf` (its Drop was disengaged above), opened `READ_CONTROL |
    // FILE_GENERIC_READ` on a verified regular file; transferring it to
    // `std::fs::File` via `from_raw_handle` gives the `File` sole
    // ownership and the duty to `CloseHandle` it on drop.
    let file = unsafe { std::fs::File::from_raw_handle(raw) };
    read_bounded(file)
}

/// Verified directory listing (Windows); names are re-validated in
/// [`list`].
#[cfg(windows)]
fn verified_dir_names(root: &Path) -> Result<Vec<String>, ShellError> {
    let handles = walk_verified_ancestors(root)?;
    let entries = std::fs::read_dir(root).map_err(|_| ShellError::InsecureProfile)?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| ShellError::InsecureProfile)?;
        let name = entry.file_name();
        if let Some(name) = name.to_str() {
            if name != "." && name != ".." {
                names.push(name.to_string());
            }
        }
    }
    drop(handles);
    Ok(names)
}
mod fields;

#[cfg(test)]
mod hostile_tests;

#[cfg(windows)]
use std::ffi::OsString;
use std::io;
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
#[cfg(not(windows))]
use std::path::Path;
#[cfg(windows)]
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
use rustix::fs::{renameat_with, RenameFlags, CWD};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
pub(super) fn rename_no_replace(source: &Path, output: &Path) -> io::Result<()> {
    renameat_with(CWD, source, CWD, output, RenameFlags::NOREPLACE)?;
    Ok(())
}

#[cfg(windows)]
pub(super) fn rename_no_replace(source: &Path, output: &Path) -> io::Result<()> {
    /// True when the path already carries the `\\?\` verbatim prefix (or the
    /// `\\?\UNC\` variant, which also starts with it).
    fn is_verbatim(path: &Path) -> bool {
        let wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
        let extended_prefix = "\\\\?\\".encode_utf16().collect::<Vec<_>>();
        wide.starts_with(&extended_prefix)
    }

    /// Apply the `\\?\` / `\\?\UNC\` prefix exactly once; a path that is
    /// already verbatim is returned unchanged, never double-prefixed.
    fn extended(path: &Path) -> OsString {
        let wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
        let extended_prefix = "\\\\?\\".encode_utf16().collect::<Vec<_>>();
        if wide.starts_with(&extended_prefix) {
            return path.as_os_str().to_os_string();
        }
        let unc_prefix = "\\\\".encode_utf16().collect::<Vec<_>>();
        let mut result = if wide.starts_with(&unc_prefix) {
            "\\\\?\\UNC\\".encode_utf16().collect::<Vec<_>>()
        } else {
            extended_prefix
        };
        if wide.starts_with(&unc_prefix) {
            result.extend_from_slice(&wide[2..]);
        } else {
            result.extend_from_slice(&wide);
        }
        OsString::from_wide(&result)
    }

    /// Resolve and canonicalize a NORMAL path first (this folds forward
    /// slashes, relative segments, and 8.3 names, and requires the path to
    /// exist), and only then receive the verbatim prefix. An already-prefixed
    /// path is never canonicalized — verbatim paths reject non-normalized
    /// spellings, and it may be non-normalized by contract.
    fn canonical_extended(path: &Path) -> io::Result<OsString> {
        if is_verbatim(path) {
            return Ok(extended(path));
        }
        let canonical = path.canonicalize()?;
        Ok(extended(&canonical))
    }

    fn wide_path(path: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "publication path contains an interior NUL",
            ));
        }
        wide.push(0);
        Ok(wide)
    }

    // The source exists: canonicalize it while it does.
    let source = wide_path(&canonical_extended(source)?)?;
    // The destination may not exist and must never be canonicalized:
    // canonicalize its parent, append the final component, then the verbatim
    // prefix applies to both canonical paths.
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canonical_parent = PathBuf::from(canonical_extended(parent)?);
    let file_name = output.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "destination has no final name")
    })?;
    // Win32 strips trailing dots and spaces from the final path component,
    // so a name like `target.` or `target ` would rename to `target` —
    // silently bypassing the no-replace guarantee. Reject it up front.
    let final_name = file_name.to_string_lossy();
    if final_name.ends_with('.') || final_name.ends_with(' ') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination final component ends in a dot or space",
        ));
    }
    let output = wide_path(canonical_parent.join(file_name).as_os_str())?;
    // SAFETY: Both pointers refer to owned, NUL-terminated UTF-16 buffers
    // without interior NULs, valid for the duration of this call. Zero is a
    // valid flag mask and allows neither replacement nor cross-volume copying.
    if unsafe { MoveFileExW(source.as_ptr(), output.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple", windows)))]
pub(super) fn rename_no_replace(_source: &Path, _output: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace rename is unsupported on this target",
    ))
}

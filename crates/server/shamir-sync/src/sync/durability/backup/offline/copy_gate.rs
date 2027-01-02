//! Restore-side copy gate (round-2 finding 1): the ledger binding the step-3
//! walk to the VERIFIED manifest, and its typed refusals.

use shamir_collections::TMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::super::online::manifest::BACKUP_META_FILE_NAME;

use super::{
    list_strict, open_strict, resolve_source, BackupError, EntryKind, ManifestFileEntry, OutputDir,
    MANIFEST_FILE_NAME,
};

// Mirrors offline.rs's hash-stream buffer.
const COPY_STREAM_BUFFER_SIZE: usize = 1024 * 1024;

/// The permission bits a copy keeps: never set-uid, set-gid or sticky, which
/// would lend the copier's account to whoever runs the file.
#[cfg(unix)]
pub(crate) fn plain_mode(source: fs::Permissions) -> fs::Permissions {
    fs::Permissions::from_mode(source.mode() & 0o777)
}

#[cfg(not(unix))]
pub(crate) fn plain_mode(source: fs::Permissions) -> fs::Permissions {
    source
}

/// Typed refusal of the RESTORE-side copy gate: the walk refuses any
/// regular file the verified manifest does not cover, and every copied
/// listed file is checked against its verified entry before it counts as
/// copied. `backup()` passes no ledger and can only ever see [`Self::Io`].
#[derive(Debug)]
pub(crate) enum CopyGateError {
    Io(std::io::Error),
    /// The no-follow open of a source leaf refused it as a symlink /
    /// reparse point / directory / other non-regular object. Only ever
    /// produced where a ledger exists (the restore path); the backup path
    /// maps the same open failure to [`Self::Io`]. Manifest-relative
    /// slash-separated path only — never the staging root.
    NotARegularFile {
        path: String,
    },
    /// A regular file present in the snapshot that neither the verified
    /// manifest lists nor is one of the format's root control files.
    /// Manifest-relative slash-separated path only — never the staging root.
    UnmanifestedFile(String),
    /// A manifest-listed file's copied bytes differ from its verified entry
    /// (size and/or sha256). Manifest-relative path only; what the refused
    /// file holds, its size and hash, is not carried.
    ListedFileMismatch {
        path: String,
        expected_sha256: String,
        expected_size_bytes: u64,
    },
}

/// What the verified manifest allows the restore walk to copy: the exact
/// set of manifest-listed relative paths, rooted at the snapshot directory
/// the verification consumed, PLUS the version's root control files.
/// Reuses the verifiers' inventory rule — every on-disk file must be
/// accounted for by `manifest.files` (which for v2 already includes the
/// wal segments and their `.meta` sidecars) EXCEPT the root control
/// files: `manifest.json` for EVERY version, plus `backup.meta.json` for
/// v2 only (v1's verifier refuses a root `backup.meta.json` as
/// unmanifested, so a v1 ledger must refuse it in the walk too). The
/// version flag is derived from the [`VerifiedManifest`] variant at the
/// call site — no second source of truth. Wal directories need no extra
/// allowance: the verifier refuses any unaccounted file in them, so
/// everything on disk there is listed.
pub(crate) struct RestoreCopyLedger {
    root: PathBuf,
    listed: TMap<String, ManifestFileEntry>,
    /// Whether the manifest version's verifier exempts the root
    /// `backup.meta.json` sidecar from its inventory (v2: yes, v1: no).
    allows_backup_meta: bool,
}

impl RestoreCopyLedger {
    /// Build the ledger from the VERIFIED manifest over `root` — the same
    /// snapshot directory verification consumed, so the walk and the
    /// verification see one path identity. `allows_backup_meta` must come
    /// from the SAME verified manifest's version (v2: `true`, v1:
    /// `false`) — the caller derives it from the variant it holds, so the
    /// ledger's allow-set always equals that verifier's.
    pub(crate) fn new(root: &Path, files: &[ManifestFileEntry], allows_backup_meta: bool) -> Self {
        RestoreCopyLedger {
            root: root.to_path_buf(),
            listed: files
                .iter()
                .map(|entry| (entry.path.clone(), entry.clone()))
                .collect(),
            allows_backup_meta,
        }
    }

    /// Manifest-relative, slash-normalized form of an absolute path this
    /// walk produced (every walked path is `root`-prefixed by
    /// construction). Exact spelling: the v2 verifier already refuses
    /// case-folded duplicates, so no folding here.
    pub(crate) fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// The version-aware root control-file set: `manifest.json` for every
    /// version, plus `backup.meta.json` only when the verified manifest is
    /// v2.
    fn is_root_control_file(&self, rel: &str) -> bool {
        rel == MANIFEST_FILE_NAME || (self.allows_backup_meta && rel == BACKUP_META_FILE_NAME)
    }
}

/// Stream `input` into `output`, hashing the bytes ACTUALLY WRITTEN in
/// the same pass (finding 1a — no second read a racing writer could
/// interleave with), then gate against the verified ledger entry BEFORE
/// returning success (finding 1a) or refuse an unlisted regular file
/// (finding 1b).
pub(crate) fn stream_copy(
    input: &mut File,
    output: &mut File,
    opened_size: u64,
    gate: Option<(&RestoreCopyLedger, &str)>,
) -> Result<(u64, String), CopyGateError> {
    let mut hasher = gate.is_some().then(Sha256::new);
    let mut buffer = vec![0u8; COPY_STREAM_BUFFER_SIZE];
    let mut n = 0u64;
    loop {
        let read = input.read(&mut buffer).map_err(CopyGateError::Io)?;
        if read == 0 {
            break;
        }
        if let Some(hasher) = hasher.as_mut() {
            hasher.update(&buffer[..read]);
        }
        output
            .write_all(&buffer[..read])
            .map_err(CopyGateError::Io)?;
        n += read as u64;
    }
    let actual_sha256 = hasher
        .map(|hasher| hex::encode(hasher.finalize()))
        .unwrap_or_default();
    if let Some((ledger, rel)) = gate {
        if let Some(entry) = ledger.listed.get(rel) {
            // Compare BEFORE the caller counts this file as copied (1a)
            // and BEFORE the generic opened-size check (finding: a listed
            // file whose LENGTH changed must report the truthful
            // ListedFileMismatch, not generic I/O) — the entry comparison
            // fully subsumes the length consistency check for listed
            // files.
            if n != entry.size_bytes || actual_sha256 != entry.sha256 {
                return Err(CopyGateError::ListedFileMismatch {
                    path: rel.to_string(),
                    expected_sha256: entry.sha256.clone(),
                    expected_size_bytes: entry.size_bytes,
                });
            }
        } else {
            // Unlisted (control or rogue): the opened-size check is the
            // only consistency check available here.
            if n != opened_size {
                return Err(CopyGateError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "snapshot file changed while copying",
                )));
            }
            if !ledger.is_root_control_file(rel) {
                // Finding 1b: an unlisted regular file is never published.
                return Err(CopyGateError::UnmanifestedFile(rel.to_string()));
            }
        }
    } else if n != opened_size {
        // Backup path (no ledger): same generic consistency check.
        return Err(CopyGateError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "snapshot file changed while copying",
        )));
    }
    Ok((n, actual_sha256))
}

/// A verification refusal for a restore: what kind it was, without the names,
/// sizes or hashes of what was refused.
pub(crate) fn describe_refusal(error: &BackupError) -> String {
    let what = match error {
        BackupError::Io(error) => return format!("io error ({})", error.kind()),
        BackupError::ChecksumMismatch { .. } => "checksum mismatch",
        BackupError::UnmanifestedFile(_) => "a file the manifest does not list",
        BackupError::ManifestInvalid(_) => "the manifest is invalid",
        BackupError::UnsafeManifestPath(_) => "unsafe manifest entry path",
        BackupError::UnconfinedManifestPath(_) | BackupError::ManifestPathNotRegularFile(_) => {
            "a manifest path is refused"
        }
        BackupError::DuplicateManifestEntry(_) => "duplicate manifest entry",
        BackupError::CacheManifestPath(_) => "the manifest lists a cache path",
        BackupError::NonCanonicalWalName { .. }
        | BackupError::UndeclaredWalFile { .. }
        | BackupError::WalFileUnmanifested(_)
        | BackupError::WalFileOutsideDir { .. }
        | BackupError::DuplicateWalDir { .. }
        | BackupError::WalListingPathMismatch { .. } => "the wal listing is refused",
        other => return other.to_string(),
    };
    what.to_string()
}

/// The copy of `backup` and of `restore`'s staging. The source and the existing
/// destination `dst` are resolved once, and every name below them is opened or
/// created through directory handles, following no link at any depth.
///
/// F-19 (#812): fsyncs `dst` once every entry this call added to it has been
/// written (see the sync at the end of [`copy_tree`]) — so
/// every directory the walk writes into, at every recursion level, gets its
/// own directory-entry fsync, not just the top-level destination a caller
/// passes in. Cache exclusion applies only to the root invocation; nested
/// directories named `cache` remain ordinary user data.
///
/// `ledger` binds the walk to the verified manifest (round-2 finding 1):
/// `Some` on the restore path (hash + entry comparison in the copy pass;
/// unlisted regular files refuse), `None` on the backup path (backup WRITES
/// the manifest after the walk — nothing to compare against, nothing may
/// refuse).
pub(crate) fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
    bytes: &mut u64,
    files: &mut u64,
    exclude_cache: bool,
    top_level: bool,
    ledger: Option<&RestoreCopyLedger>,
) -> Result<(), CopyGateError> {
    let real = resolve_source(src).map_err(CopyGateError::Io)?;
    let dst = OutputDir::open(dst).map_err(CopyGateError::Io)?;
    copy_tree(
        (real.as_path(), src),
        &dst,
        bytes,
        files,
        exclude_cache && top_level,
        ledger,
    )
}

/// A journal directory (`*.shamirwal`) hosts the WAL's fixed control names.
fn is_journal_dir_name(name: &OsStr) -> bool {
    let suffix = b".shamirwal";
    let Some(text) = name.to_str() else {
        return false;
    };
    let bytes = text.as_bytes();
    if bytes.ends_with(suffix) {
        return true;
    }
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        return bytes.len() >= suffix.len()
            && bytes[bytes.len() - suffix.len()..].eq_ignore_ascii_case(suffix);
    }
    false
}

/// The `WAL_START` control name, with case aliases on the case-insensitive
/// filesystems (Windows, macOS).
fn is_wal_start_marker(name: &OsStr) -> bool {
    if name == OsStr::new("WAL_START") {
        return true;
    }
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        return name
            .to_str()
            .is_some_and(|text| text.eq_ignore_ascii_case("WAL_START"));
    }
    false
}

/// One directory of the walk: `src` is where it is read from and how the
/// caller names it.
fn copy_tree(
    src: (&Path, &Path),
    dst: &OutputDir,
    bytes: &mut u64,
    files: &mut u64,
    exclude_cache: bool,
    ledger: Option<&RestoreCopyLedger>,
) -> Result<(), CopyGateError> {
    let (real, named) = src;
    let in_journal = named.file_name().is_some_and(is_journal_dir_name);
    for (file_name, kind) in list_strict(real).map_err(CopyGateError::Io)? {
        if exclude_cache && file_name == "cache" {
            continue;
        }
        // A restored directory still holds the manifest of its snapshot; the
        // new one is written after the walk, and only under a free name.
        if exclude_cache && ledger.is_none() && file_name == MANIFEST_FILE_NAME {
            continue;
        }
        let path = named.join(&file_name);
        // A directory or a link wearing the control name is refused, never
        // skipped: the marker must stay a regular file or the copy is not a
        // journal the engine would accept.
        if in_journal && is_wal_start_marker(&file_name) && kind != EntryKind::File {
            return Err(CopyGateError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("WAL_START entry {:?} is not a regular file", path),
            )));
        }
        if file_name.to_str().is_none() {
            if let Some(ledger) = ledger {
                return Err(CopyGateError::UnmanifestedFile(ledger.relative(&path)));
            }
            // Links and the like are left out below, whatever their name.
            if matches!(kind, EntryKind::Dir | EntryKind::File) {
                return Err(CopyGateError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("backup path {:?} is not valid UTF-8", path),
                )));
            }
        }
        let source = real.join(&file_name);
        match kind {
            EntryKind::Dir => {
                let target = dst.dir(&file_name).map_err(CopyGateError::Io)?;
                let inner = (source.as_path(), path.as_path());
                copy_tree(inner, &target, bytes, files, false, ledger)?;
            }
            EntryKind::File => {
                // The opened source handle is the one copied and hashed.
                let mut input = open_strict(&source).map_err(|e| match (&ledger, e.kind()) {
                    // Truthful typed refusal where the ledger exists: the
                    // no-follow open refused the entry as a link or a
                    // non-regular object. The backup path has no ledger and
                    // no manifest-relative path — generic Io.
                    (Some(ledger), io::ErrorKind::InvalidData) => CopyGateError::NotARegularFile {
                        path: ledger.relative(&path),
                    },
                    _ => CopyGateError::Io(e),
                })?;
                let input_metadata = input.metadata().map_err(CopyGateError::Io)?;
                let opened_size = input_metadata.len();
                // `fs::copy` kept the source permissions; the streamed copy
                // must too (a 0600 key must not become 0644 under the umask).
                let source_permissions = plain_mode(input_metadata.permissions());
                let mut output = dst
                    .create(&file_name, Some(&source_permissions))
                    .map_err(CopyGateError::Io)?;
                // Finding 1a/1b: copy+hash in one pass, gate on the verified
                // ledger entry before this file counts as copied.
                let gate = ledger.map(|ledger| (ledger, ledger.relative(&path)));
                let (n, _staged_digest) = stream_copy(
                    &mut input,
                    &mut output,
                    opened_size,
                    gate.as_ref().map(|(ledger, rel)| (*ledger, rel.as_str())),
                )?;
                output
                    .set_permissions(source_permissions)
                    .map_err(CopyGateError::Io)?;
                output.sync_all().map_err(CopyGateError::Io)?;
                // F-12 (#812): the copy's own handle is synced in place, so
                // the copied bytes are durable before this returns.
                *bytes += n;
                *files += 1;
            }
            // Links / sockets / fifos: skip with a warning. A fjall database
            // is a directory tree of journal (`*.jnl`) + LSM segment files —
            // none of those should normally be one of these.
            EntryKind::Other => {
                tracing::warn!(path = %path.display(), "backup: skipping non-regular file");
            }
        }
    }
    // F-19 (#812): fsync `dst` once every entry this invocation added to it
    // (copied files, newly-created subdirectories) has been written — this
    // makes those DIRECTORY ENTRIES durable, not just the copied files'
    // CONTENT (handled above). Each nested subdirectory gets its own entries
    // made durable by its own invocation; `backup()`'s `dest_dir` additionally
    // gets a final fsync after `write_manifest`. Log-only on failure, same
    // contract as `fsync_dir`'s other call sites.
    dst.sync();
    Ok(())
}

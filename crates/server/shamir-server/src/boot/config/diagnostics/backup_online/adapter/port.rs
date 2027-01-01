//! `OnlineBackupPort` implementation over the engine facade (R2a step 3a).
//!
//! Design: `docs/dev-artifacts/design/online-backup.md` §4.2 (steps A–G),
//! Q8 (in-memory repos), Q9 (catalogue snapshot). The adapter drives the
//! synchronous protocol from a blocking thread and bridges to the async
//! `RepoInstance` facade (`capture_point` / `seal_point` /
//! `acquire_truncation_pin`, `crates/engine/shamir-engine/src/repo/instance/
//! repo_instance/lifecycle/online_backup.rs`) through the server's runtime
//! handle (`Handle::block_on` on a blocking thread — never on a runtime
//! worker; large futures are `Box::pin`ed in the bridge helper per the
//! dispatch-depth rule).
//!
//! Facade gaps (reported; NOT worked around by reaching into internals):
//! * `CapturedPoint::schema_version` has no facade accessor; the manifest
//!   v2 field is reported as `0` (informational metadata, not a
//!   consistency point).
//!
//! The system-store consistency point comes from
//! `ShamirDb::capture_system_store_point()` (design Q4 / protocol step B):
//! it resolves the SYSTEM repository and runs its `capture_point()` —
//! flush under the writer-drain barrier, reporting the highest
//! fully-captured SYSTEM-repo WAL position, monotonic across catalogue
//! writes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use shamir_collections::{TFxMap, TFxSet};
use shamir_db::engine::repo::repo_instance::{OnlineBackupError, SealHold, TruncationPinGuard};
use shamir_db::engine::repo::RepoInstance;
use shamir_db::ShamirDb;
use shamir_types::types::value::QueryValue;
use tokio::runtime::Handle;
use tokio::sync::OwnedRwLockReadGuard;

use crate::sync::durability::backup::online::progress::{BackupStage, CancelFlag};
use crate::sync::durability::backup::online::wal_capture::{
    CapturedPoint, OnlineBackupPort, PortError, RepoSource,
};

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;

/// Stage hints written by the adapter at port-call boundaries. The protocol
/// has no progress callback, so the registry derives the live stage from
/// these hints (design §4.7 progress: stage-level fidelity; per-repo
/// hashed-byte counters become visible only after the run updates them
/// through `BackupProgress`).
pub mod stage_hint {
    pub const PREPARING: u8 = 0;
    pub const COPYING: u8 = 1;
    pub const SEALING: u8 = 2;
    pub const VERIFYING: u8 = 3;
}

/// State the adapter shares with the registry while a run executes.
#[derive(Debug, Default)]
pub struct PortRunState {
    /// Stage hint (see [`stage_hint`]).
    stage: AtomicU8,
    /// Repos excluded from the captured set, with the reason (Q8/Q9).
    excluded: Mutex<Vec<String>>,
    /// `"<db>/<repo>"` of the copied repos in the step-A catalogue snapshot;
    /// `None` until it is taken.
    snapshot: Mutex<Option<TFxSet<String>>>,
}

/// What a backup does with the repository of a catalogue row.
pub(crate) enum CatalogueRepo {
    /// It has files and a live instance.
    Copied {
        db_name: String,
        repo_name: String,
        store_dir: PathBuf,
    },
    /// Q8: it has no files.
    InMemory,
    /// Q9: a row without a live instance, a dropped repo's inert orphan dir.
    Dropped,
}

/// The name and the fate of the repository of `record`. The snapshot and the
/// count made at the end of a run both read it, so they count the same set.
pub(crate) fn catalogue_repo(
    db: &ShamirDb,
    record: &QueryValue,
) -> Option<(String, CatalogueRepo)> {
    let QueryValue::Map(fields) = record else {
        return None;
    };
    let db_name = fields.get("db_name").and_then(|v| v.as_str())?;
    let repo_name = fields.get("repo_name").and_then(|v| v.as_str())?;
    let repo = match fields.get("path").and_then(|v| v.as_str()) {
        None => CatalogueRepo::InMemory,
        Some(path)
            if db
                .get_db(db_name)
                .and_then(|d| d.get_repo(repo_name))
                .is_some() =>
        {
            CatalogueRepo::Copied {
                db_name: db_name.to_string(),
                repo_name: repo_name.to_string(),
                store_dir: PathBuf::from(path),
            }
        }
        Some(_) => CatalogueRepo::Dropped,
    };
    Some((format!("{db_name}/{repo_name}"), repo))
}

impl PortRunState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Repos excluded from the captured set (in-memory, Q8; no live
    /// instance — an inert orphan dir still copied by the residual pass).
    pub fn excluded_repos(&self) -> Vec<String> {
        self.excluded.lock().clone()
    }

    /// Repos in the step-A catalogue snapshot.
    pub fn snapshot_count(&self) -> usize {
        self.snapshot.lock().as_ref().map_or(0, |names| names.len())
    }

    /// How many of the `live` repos the snapshot does not have; none without
    /// a snapshot, which leaves nothing to compare with.
    pub fn created_since_snapshot(&self, live: impl FnOnce() -> Vec<String>) -> usize {
        if self.snapshot.lock().is_none() {
            return 0;
        }
        let live = live();
        let snapshot = self.snapshot.lock();
        snapshot.as_ref().map_or(0, |names| {
            live.iter().filter(|name| !names.contains(*name)).count()
        })
    }

    /// Stage hint mapped to a protocol stage.
    pub fn stage(&self) -> BackupStage {
        match self.stage.load(Ordering::Acquire) {
            stage_hint::COPYING => BackupStage::Copying,
            stage_hint::SEALING => BackupStage::Sealing,
            stage_hint::VERIFYING => BackupStage::Verifying,
            _ => BackupStage::Preparing,
        }
    }

    fn set_stage(&self, stage: u8) {
        self.stage.store(stage, Ordering::Release);
    }
}

/// Longest a starting backup waits for a running schema migration, catalogue
/// change or removal of dropped data before it fails.
const CHANGE_WAIT: Duration = Duration::from_secs(600);

/// The wait after which the log says why the run is still `Preparing`.
const WAIT_NOTICE: Duration = Duration::from_secs(5);

/// The port over the engine facade. One instance per run: the catalogue is
/// snapshotted on the first `catalogue()` call (step A) and never re-read
/// (Q9).
pub struct EngineBackupPort {
    db: Arc<ShamirDb>,
    /// The server data dir (the protocol's `source_root`).
    data_dir: PathBuf,
    /// The server runtime handle; async facade calls are bridged through it.
    runtime: Handle,
    run: Arc<PortRunState>,
    /// `"<db>/<repo>"` -> `(db, repo, store_dir)` for the captured set.
    captured: Mutex<TFxMap<String, (String, String, PathBuf)>>,
    /// Step-A truncation pins, held until `release_pins` (drop; idempotent).
    pins: Mutex<Vec<TruncationPinGuard>>,
    /// First retained segment of the pinned system-store WAL, if file-backed.
    system_wal_first: Mutex<Option<u64>>,
    /// Seal holds per repo, kept until `end_seal` (design "Step 1d
    /// decisions" (a)); removing the entry drops the hold (idempotent).
    seals: Mutex<TFxMap<String, SealHold>>,
    /// Keeps dropped data on disk from step A to `release_pins`: the copy
    /// passes must not see directories vanish.
    reclaim_hold: Mutex<Option<(OwnedRwLockReadGuard<()>, Arc<()>)>>,
    /// The run's cancellation, which also ends the wait of step A.
    cancel: CancelFlag,
}

impl EngineBackupPort {
    /// Build the port for one run. `data_dir` must be the same root the
    /// protocol copies (`source_root`).
    pub fn new(
        db: Arc<ShamirDb>,
        data_dir: PathBuf,
        runtime: Handle,
        run: Arc<PortRunState>,
    ) -> Self {
        Self {
            db,
            data_dir,
            runtime,
            run,
            captured: Mutex::new(TFxMap::default()),
            pins: Mutex::new(Vec::new()),
            system_wal_first: Mutex::new(None),
            seals: Mutex::new(TFxMap::default()),
            reclaim_hold: Mutex::new(None),
            cancel: CancelFlag::default(),
        }
    }

    /// Cancel `cancel` to end the wait of step A too.
    pub fn with_cancel(mut self, cancel: CancelFlag) -> Self {
        self.cancel = cancel;
        self
    }

    /// Step A keeps the data still. Schema migrations, catalogue changes and
    /// removals under way are waited for, no longer than [`CHANGE_WAIT`] and
    /// not past a cancel.
    fn hold_data(&self) -> Result<(OwnedRwLockReadGuard<()>, Arc<()>), PortError> {
        let hold = self.bridge(async {
            let waiting = self.db.hold_dropped_data_within(CHANGE_WAIT);
            tokio::pin!(waiting);
            tokio::select! {
                biased;
                held = &mut waiting => return held,
                () = self.cancel.cancelled() => return None,
                () = tokio::time::sleep(WAIT_NOTICE) => tracing::warn!(
                    "online backup waits for a running schema migration, catalogue change \
                     or removal of dropped data"
                ),
            }
            tokio::select! {
                biased;
                held = &mut waiting => held,
                () = self.cancel.cancelled() => None,
            }
        });
        hold.ok_or(PortError::ChangesRunning {
            waited_secs: CHANGE_WAIT.as_secs(),
        })
    }

    /// Bridge an async facade call onto the runtime handle from the
    /// blocking thread. `Box::pin`: large engine futures at the call site
    /// (dispatch-depth rule).
    fn bridge<F: std::future::Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(Box::pin(future))
    }

    /// The engine seal barrier under cancellation and the repo's absolute
    /// seal budget deadline. The barrier future runs to its NATURAL
    /// completion — it is never dropped, `select`ed against or wrapped in
    /// `timeout_at` from outside (R2a follow-up 3): the controlled facade
    /// [`RepoInstance::seal_point_controlled`] consults the caller's
    /// cancellation closure and the deadline ONLY at its own named step
    /// boundaries, strictly between mutating awaits (gate-close RMW,
    /// zero-lease wait, drain, pause acquisition, recheck, flush). A fired
    /// checkpoint returns the typed
    /// [`OnlineBackupError::Cancelled`] / [`OnlineBackupError::DeadlineExceeded`]
    /// and the engine's RAII owners fail closed on that ordinary error
    /// return — pause released first, gate reopened last, no snapshot.
    /// In-flight blocking I/O is not preempted: a barrier step blocked on
    /// a straggler syscall runs to completion before the next checkpoint
    /// is observed, so a straggler can extend the closed window —
    /// fail-closed either way (the protocol removes the destination).
    fn seal_bridge(
        &self,
        repo: &str,
        instance: RepoInstance,
        deadline: Option<Instant>,
        cancel: &CancelFlag,
    ) -> Result<SealHold, PortError> {
        // The closure is consulted by the engine at each step boundary;
        // the flag is a cheap atomic/token check (no locking, no await).
        let cancel = cancel.clone();
        self.bridge(instance.seal_point_controlled(deadline, move || cancel.is_cancelled()))
            .map_err(|error| PortError::Seal {
                repo: repo.to_string(),
                source: Self::barrier_error(repo, error),
            })
    }

    /// Resolve the live repo instance for a captured `"db/repo"` key.
    fn resolve(&self, key: &str) -> Option<RepoInstance> {
        let (db_name, repo_name, _store_dir) = self.captured.lock().get(key)?.clone();
        self.db.get_db(&db_name)?.get_repo(&repo_name)
    }

    /// Map a typed barrier failure into a `PortError`, preserving the repo
    /// name and the failure text (facade errors carry no `io::Error`).
    fn barrier_error(repo: &str, error: OnlineBackupError) -> std::io::Error {
        io::Error::other(format!("repo {repo}: {error}"))
    }

    /// The store dir's path relative to the data dir, forward-slash
    /// separated (mirrors the protocol's manifest paths).
    fn store_dir_rel(&self, store_dir: &Path) -> String {
        store_dir
            .strip_prefix(&self.data_dir)
            .map(rel_slash)
            .unwrap_or_else(|_| store_dir.to_string_lossy().into_owned())
    }
}

/// Copies the bytes into a new file, leaving the source's mode behind.
fn copy_content(source: &Path, destination: &Path) -> io::Result<()> {
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    io::copy(&mut fs::File::open(source)?, &mut output)?;
    Ok(())
}

/// Copy a Fjall directory for validation without exposing the backup tree to recovery writes.
fn copy_validation_tree(source: &Path, destination: &Path, depth: usize) -> io::Result<()> {
    const MAX_DEPTH: usize = 64;
    if depth > MAX_DEPTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "server_meta tree is too deep",
        ));
    }
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        let metadata = fs::symlink_metadata(&source_path)?;
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported server_meta symlink",
            ));
        } else if metadata.is_dir() {
            copy_validation_tree(&source_path, &destination_path, depth + 1)?;
        } else if metadata.is_file() {
            copy_content(&source_path, &destination_path)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported server_meta entry",
            ));
        }
    }
    Ok(())
}

/// The online copy omits Fjall's `lock` artifact and Fjall recovery opens it
/// without create; restore recreates it, so the private scratch clone must too.
fn recreate_fjall_lock(store: &Path) -> io::Result<()> {
    if !store.join("version").is_file() || !store.join("keyspaces").is_dir() {
        return Ok(());
    }
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(store.join("lock"))
    {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

struct ValidationTempDir {
    path: PathBuf,
}

fn default_candidate_name(id: u64) -> String {
    format!("shamir-backup-validation-{}-{id}", std::process::id())
}

impl ValidationTempDir {
    fn new() -> io::Result<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            #[cfg(test)]
            let candidate = validation_root_candidate();
            #[cfg(test)]
            let path = candidate
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join(default_candidate_name(id)));
            #[cfg(not(test))]
            let path = std::env::temp_dir().join(default_candidate_name(id));
            // Exclusive private create: a pre-existing path (planted or
            // otherwise) is NEVER adopted or deleted — the guard only ever
            // removes a directory this call created.
            match shamir_private_dir::create_exclusive_private_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate validation directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ValidationTempDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(
                    path = %self.path.display(),
                    %error,
                    "failed to remove validation directory"
                );
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    static VALIDATION_ROOT_CANDIDATE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only seam: overrides the allocator's FIRST candidate root name.
#[cfg(test)]
pub(crate) fn set_validation_root_candidate(candidate: Option<String>) {
    VALIDATION_ROOT_CANDIDATE.with(|slot| *slot.borrow_mut() = candidate);
}

#[cfg(test)]
fn validation_root_candidate() -> Option<String> {
    VALIDATION_ROOT_CANDIDATE.with(|slot| slot.borrow_mut().take())
}

fn refuse_case_variant_reserved_names(root: &Path) -> Result<(), PortError> {
    for entry in fs::read_dir(root).map_err(PortError::SystemStore)? {
        let entry = entry.map_err(PortError::SystemStore)?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        for exact in ["audit.log", "server_meta", "audit_checkpoint"] {
            if text != exact && text.to_lowercase() == exact {
                return Err(PortError::SystemStore(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("reserved store name \"{text}\" differs from \"{exact}\" only by case"),
                )));
            }
        }
    }
    Ok(())
}

fn is_audit_archive_name(name: &str) -> bool {
    // Mirror shamir-server-security audit_appender/recovery.rs archive_name shape.
    let Some(suffix) = name.strip_prefix("audit.log.") else {
        return false;
    };
    suffix.len() == 20 && suffix.bytes().all(|byte| byte.is_ascii_digit())
}

fn copy_optional_directory(
    source_root: &Path,
    copied_root: &Path,
    name: &str,
    temp: &Path,
) -> Result<(), PortError> {
    let source = source_root.join(name);
    let copied = copied_root.join(name);
    refuse_case_variant_reserved_names(source_root)?;
    refuse_case_variant_reserved_names(copied_root)?;
    let source_meta = match fs::symlink_metadata(&source) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(PortError::SystemStore(error)),
    };
    if let Some(source_meta) = source_meta.as_ref() {
        if source_meta.file_type().is_symlink() || !source_meta.is_dir() {
            return Err(PortError::SystemStore(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("source {name} is not a regular directory"),
            )));
        }
    }
    let copied_meta = match fs::symlink_metadata(&copied) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if source_meta.is_some() && name == "audit_checkpoint" {
                return Err(PortError::SystemStore(io::Error::other(
                    "copied audit chain does not validate: audit checkpoint is missing",
                )));
            }
            if source_meta.is_some() {
                return Err(PortError::SystemStore(io::Error::other(format!(
                    "copied {name} is missing or unreadable: {error}"
                ))));
            }
            return Ok(());
        }
        Err(error) => return Err(PortError::SystemStore(error)),
    };
    if copied_meta.file_type().is_symlink() || !copied_meta.is_dir() {
        return Err(PortError::SystemStore(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("copied {name} is not a regular directory"),
        )));
    }
    let validation_copy = temp.join(name);
    copy_validation_tree(&copied, &validation_copy, 0).map_err(|error| {
        PortError::SystemStore(io::Error::other(format!(
            "copied {name} cannot be copied for validation: {error}"
        )))
    })?;
    recreate_fjall_lock(&validation_copy).map_err(|error| {
        PortError::SystemStore(io::Error::other(format!(
            "copied {name} cannot be prepared for validation: {error}"
        )))
    })?;
    Ok(())
}

fn validate_copied_data_dir(
    source_data_dir: &Path,
    copied_data_dir: &Path,
) -> Result<(), PortError> {
    let temp = ValidationTempDir::new().map_err(PortError::SystemStore)?;
    copy_optional_directory(source_data_dir, copied_data_dir, "server_meta", temp.path())?;
    copy_optional_directory(
        source_data_dir,
        copied_data_dir,
        "audit_checkpoint",
        temp.path(),
    )?;
    // The SOURCE decides only store requirement / existence / kind — never
    // contents. A post-capture rotation or retention prune may change the
    // live source after the copy; judging the copy's audit FILES against
    // the live source would either reject a valid copy or (worse) omit a
    // copied archive that boot then scans.
    let source_entries = fs::read_dir(source_data_dir).map_err(PortError::SystemStore)?;
    let mut source_has_audit_chain = false;
    for entry in source_entries {
        let entry = entry.map_err(PortError::SystemStore)?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if text != "audit.log" && !is_audit_archive_name(&text) {
            continue;
        }
        // Retention may prune an entry between listing and stat; the destination set is what boot scans.
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(PortError::SystemStore(error)),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(PortError::SystemStore(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported source audit validation entry",
            )));
        }
        source_has_audit_chain = true;
    }
    // The COMPLETED DESTINATION defines the published audit set: every
    // reserved audit entry (active log + archives) is kind-checked and
    // cloned into the validation tree, because boot scans EVERY archive of
    // the directory it opens.
    let copied_entries = fs::read_dir(copied_data_dir).map_err(PortError::SystemStore)?;
    let mut copied_has_chain = false;
    for entry in copied_entries {
        let entry = entry.map_err(PortError::SystemStore)?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if text != "audit.log" && !is_audit_archive_name(&text) {
            continue;
        }
        copied_has_chain = true;
        let copied_path = entry.path();
        let metadata = fs::symlink_metadata(&copied_path).map_err(PortError::SystemStore)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(PortError::SystemStore(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported copied audit validation entry",
            )));
        }
        copy_content(&copied_path, &temp.path().join(&name)).map_err(PortError::SystemStore)?;
    }
    if source_has_audit_chain && !copied_has_chain {
        return Err(PortError::SystemStore(io::Error::other(
            "copied audit chain does not validate: the copy lost the whole audit chain",
        )));
    }
    let meta_path = temp.path().join("server_meta");
    if meta_path.exists() {
        let store = crate::server_meta::open_existing(&meta_path).map_err(|error| {
            PortError::SystemStore(io::Error::other(format!(
                "copied server_meta cannot open: {error}"
            )))
        })?;
        let key = store.audit_chain_key().map_err(|error| {
            PortError::SystemStore(io::Error::other(format!(
                "copied audit key cannot be read: {error}"
            )))
        })?;
        // Recovery opens <data_dir>/audit_checkpoint and uses its row as a ChainScan anchor.
        let (appender, _) = store
            .open_audit_recovered_strict(temp.path(), &key)
            .map_err(|error| {
                PortError::SystemStore(io::Error::other(format!(
                    "copied audit chain does not validate: {error}"
                )))
            })?;
        drop(appender);
        drop(store);
    }
    Ok(())
}

/// Forward-slash relative path string.
fn rel_slash(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

impl OnlineBackupPort for EngineBackupPort {
    fn catalogue(&self) -> Result<Vec<RepoSource>, PortError> {
        let hold = self.hold_data()?;
        *self.reclaim_hold.lock() = Some(hold);
        // Repositories an unfinished rename left under a dead name would be
        // left out of the copy.
        // The wait for the control lock ends like the one of step A.
        let give_up = async {
            tokio::select! {
                () = self.cancel.cancelled() => {}
                () = tokio::time::sleep(CHANGE_WAIT) => {}
            }
        };
        self.bridge(self.db.finish_unfinished_renames_unless(give_up))
            .ok_or(PortError::ChangesRunning {
                waited_secs: CHANGE_WAIT.as_secs(),
            })?
            .map_err(|_| PortError::RenameUnfinished)?;
        let records = self
            .bridge(self.db.system_store().load_repositories())
            .map_err(|error| {
                PortError::SystemStore(io::Error::other(format!("catalogue load failed: {error}")))
            })?;
        let mut sources = Vec::new();
        let mut captured = self.captured.lock();
        captured.clear();
        for record in &records {
            let Some((qualified, repo)) = catalogue_repo(&self.db, record) else {
                continue;
            };
            let copied = match repo {
                CatalogueRepo::Copied {
                    db_name,
                    repo_name,
                    store_dir,
                } => Ok((db_name, repo_name, store_dir)),
                CatalogueRepo::InMemory => Err("in-memory, not copied"),
                // Still copied by the protocol's residual pass, but there is
                // nothing to pin, capture or seal.
                CatalogueRepo::Dropped => Err("dropped; dir copied as inert orphan"),
            };
            let (db_name, repo_name, store_dir) = match copied {
                Ok(repo) => repo,
                Err(reason) => {
                    self.run
                        .excluded
                        .lock()
                        .push(format!("{qualified} ({reason})"));
                    continue;
                }
            };
            // WAL dir convention (design 1.3 WAL / durability_access): a
            // sibling of the store dir, `<store file name>.shamirwal`.
            let wal_dir = store_dir.file_name().map(|name| {
                let mut wal = name.to_os_string();
                wal.push(".shamirwal");
                store_dir.with_file_name(wal)
            });
            captured.insert(qualified.clone(), (db_name, repo_name, store_dir.clone()));
            sources.push(RepoSource {
                name: qualified,
                store_dir,
                wal_dir,
            });
        }
        *self.run.snapshot.lock() = Some(captured.keys().cloned().collect());
        Ok(sources)
    }

    fn acquire_pins(&self) -> Result<(), PortError> {
        let keys: Vec<String> = self.captured.lock().keys().cloned().collect();
        let mut pins = self.pins.lock();
        match self.bridge(self.db.pin_system_wal_for_backup()) {
            Ok((guard, first)) => {
                pins.push(guard);
                *self.system_wal_first.lock() = first;
            }
            Err(_) => {
                pins.clear();
                *self.system_wal_first.lock() = None;
                return Err(PortError::PinAcquire);
            }
        }
        for key in &keys {
            let Some(repo) = self.resolve(key) else {
                // Clear under the already-held pins lock: calling
                // `release_pins` here would re-lock the same non-reentrant
                // mutex (self-deadlock).
                pins.clear();
                *self.system_wal_first.lock() = None;
                drop(pins);
                return Err(PortError::PinAcquire);
            };
            // Floor 0: retain the whole WAL history for the copy's duration
            // (the seal point is only known at step E; design 4.2 A pins
            // everything from step A).
            match self.bridge(repo.acquire_truncation_pin(0)) {
                Ok(guard) => pins.push(guard),
                Err(_) => {
                    drop(pins);
                    self.release_pins();
                    return Err(PortError::PinAcquire);
                }
            }
        }
        Ok(())
    }

    fn capture_point(&self, repo: &str) -> Result<CapturedPoint, PortError> {
        let Some(instance) = self.resolve(repo) else {
            return Err(PortError::Capture {
                repo: repo.to_string(),
                source: io::Error::other("repo vanished from the captured set"),
            });
        };
        let position =
            self.bridge(instance.capture_point())
                .map_err(|error| PortError::Capture {
                    repo: repo.to_string(),
                    source: Self::barrier_error(repo, error),
                })?;
        // Step A's truncation pin keeps this live range stable through the
        // first WAL copy pass. Read the bound from the same repo WAL group
        // after the capture barrier; the seal hold samples it again at seal.
        let bounds = self
            .bridge(instance.wal_group())
            .map_err(|error| PortError::Capture {
                repo: repo.to_string(),
                source: io::Error::other(error.to_string()),
            })?
            .backup_bounds()
            .ok_or_else(|| PortError::Capture {
                repo: repo.to_string(),
                source: io::Error::new(
                    io::ErrorKind::InvalidData,
                    "file-backed repository has no WAL backup bounds",
                ),
            })?;
        Ok(CapturedPoint {
            wal_position: position,
            first_segment: Some(bounds.0),
            active_segment: None,
            journal_from: None,
            store_dir: self.store_dir_for(repo),
            schema_version: 0,
        })
    }

    fn system_wal_first(&self) -> Option<u64> {
        *self.system_wal_first.lock()
    }

    fn capture_system_store(&self) -> Result<u64, PortError> {
        // The system store IS a `RepoInstance` (SYSTEM repo): the facade
        // runs its capture barrier (writer-drain quiesce bounded inside the
        // call) and reports the highest fully-captured SYSTEM-repo WAL
        // position — monotonic across catalogue writes (design Q4, step B;
        // manifest `consistency.system_store_version` source).
        self.bridge(self.db.capture_system_store_point())
            .map_err(|error| {
                PortError::SystemStore(io::Error::other(format!(
                    "system store capture point failed: {error}"
                )))
            })
    }

    fn seal_point(&self, repo: &str) -> Result<CapturedPoint, PortError> {
        // Direct variant without deadline/cancel: kept for existing tests
        // (the protocol's step E calls
        // [`OnlineBackupPort::seal_point_before`]).
        self.seal_point_before(repo, None, &CancelFlag::default())
    }

    /// Step E, deadline-aware (R2a-4): the SAME absolute monotonic
    /// `deadline` the caller computed and the caller's cancellation flag
    /// are handed to the engine's controlled seal barrier
    /// ([`RepoInstance::seal_point_controlled`]), which observes them only
    /// at its own step boundaries — the barrier future itself is NEVER
    /// dropped mid-await (see [`Self::seal_bridge`]). A fired checkpoint
    /// refuses the barrier through the engine's ordinary typed error path
    /// (fail-closed: pause released, gate reopened, no snapshot) and the
    /// protocol removes the destination. In-flight blocking I/O is not
    /// preempted: a step blocked on a straggler syscall completes before
    /// the next checkpoint fires, so a straggler can extend the closed
    /// window — the run still fails closed. Not covering process teardown
    /// mid-syscall.
    fn seal_point_before(
        &self,
        repo: &str,
        deadline: Option<Instant>,
        cancel: &CancelFlag,
    ) -> Result<CapturedPoint, PortError> {
        let Some(instance) = self.resolve(repo) else {
            return Err(PortError::Seal {
                repo: repo.to_string(),
                source: io::Error::other("repo vanished from the captured set"),
            });
        };
        self.run.set_stage(stage_hint::SEALING);
        let hold = self.seal_bridge(repo, instance, deadline, cancel)?;
        let position = hold.position();
        let bounds = hold.backup_bounds();
        let (first_segment, active_segment, min_positive) = match bounds {
            Some(bounds) => bounds,
            None => {
                return Err(PortError::Seal {
                    repo: repo.to_string(),
                    source: io::Error::new(
                        io::ErrorKind::InvalidData,
                        "file-backed repository has no WAL backup bounds",
                    ),
                });
            }
        };
        let journal_from = match min_positive.or_else(|| position.checked_add(1)) {
            Some(from)
                if from > 0 && (from <= position || position.checked_add(1) == Some(from)) =>
            {
                from
            }
            _ => {
                return Err(PortError::Seal {
                    repo: repo.to_string(),
                    source: io::Error::new(
                        io::ErrorKind::InvalidData,
                        "impossible WAL version boundary",
                    ),
                });
            }
        };
        let point = CapturedPoint {
            wal_position: position,
            first_segment: Some(first_segment),
            active_segment: Some(active_segment),
            journal_from: Some(journal_from),
            store_dir: self.store_dir_for(repo),
            schema_version: 0,
        };
        self.seals.lock().insert(repo.to_string(), hold);
        Ok(point)
    }

    /// Called at the C start, before the first WAL pass: writers are
    /// visibly RUNNING again, so the live status publishes the real phase
    /// `Copying` and e2e tests can prove the copy overlaps the
    /// writer-running phase.
    fn begin_copy(&self) {
        self.run.set_stage(stage_hint::COPYING);
    }

    /// Called at the real F start: the live status moves from `Sealing`
    /// to `Verifying` once the seal loop over the repos has finished, so
    /// end_seal no longer publishes a misleading Verifying stage early.
    fn begin_verify(&self) {
        self.run.set_stage(stage_hint::VERIFYING);
    }

    fn validate_copied_data_dir(&self, copied_data_dir: &Path) -> Result<(), PortError> {
        validate_copied_data_dir(&self.data_dir, copied_data_dir)
    }

    fn end_seal(&self, repo: &str) {
        // The stage hint stays SEALING here: the protocol's seal loop
        // continues over the remaining repos, and VERIFYING is published
        // only later by `begin_verify` at the real F start. The hold is
        // extracted under the lock and dropped OUTSIDE it: its `Drop` reopens the
        // commit gate (a measured, potentially slow synchronous reopen)
        // and must not hold the seal-map mutex while doing so.
        let hold = self.seals.lock().remove(repo);
        drop(hold);
    }

    fn release_pins(&self) {
        self.pins.lock().clear();
        *self.system_wal_first.lock() = None;
        *self.reclaim_hold.lock() = None;
    }
}

impl EngineBackupPort {
    /// Test-only narrow access: number of step-A pins currently held on
    /// this adapter (the production surface stays closed; regression
    /// evidence that a failed `acquire_pins` released everything).
    #[cfg(test)]
    pub(crate) fn test_held_pins(&self) -> usize {
        self.pins.lock().len()
    }

    /// The captured repo's store dir path relative to the data dir, from
    /// the step-A snapshot (the instance exposes no path accessor).
    fn store_dir_for(&self, repo: &str) -> String {
        match self.captured.lock().get(repo) {
            Some((_db, _name, store_dir)) => self.store_dir_rel(store_dir),
            None => String::new(),
        }
    }
}

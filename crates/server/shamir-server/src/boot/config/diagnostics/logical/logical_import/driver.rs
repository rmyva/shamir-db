//! Orchestrator for the offline `logical-import` CLI:
//! lock → target check → preflight → idempotent-retry check → stage → load →
//! validate → receipt → publish, with progress on stderr. Cancellation is
//! observed at phase boundaries and between artifact frames and discards the
//! stage; after a successful publish it reports success.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use sha2::Digest;
use shamir_db::{database_name_refusal_rule, DbError, ShamirDb, SystemStoreConfig};
use shamir_server_security::user_directory::FjallUserDirectory;
use shamir_sync::backup::open_source_file;
use shamir_sync::format_stamp::{inspect, inspect_gate, EpochPolicy, StampOutcome, StampState};
use std::io::{Read, Write};
use tokio_util::sync::CancellationToken;

use super::args::LogicalImportArgs;
use super::error::LogicalImportError;
use super::load::preflight::Preflight;
use super::load::{stage_load, validate};
use super::reader::CancelledRead;
use super::stage::dir::{prepare_target_name, ImportStage};
use super::stage::lock::ImportLock;
use super::stage::receipt::{Receipt, RECEIPT_NAME};
use crate::engine::server::wait_offline_stores_released;

/// Attempt-local boundary, re-exported only for deterministic integration tests.
#[doc(hidden)]
pub use super::load::record::CommitBoundary;

fn reject_reserved_name(name: &str) -> Result<(), LogicalImportError> {
    if let Some(rule) = database_name_refusal_rule(name) {
        return Err(LogicalImportError::Engine(DbError::Validation(format!(
            "database name '{name}' {rule}"
        ))));
    }
    Ok(())
}

/// Summary of a completed (or idempotently accepted) import.
#[derive(Clone, Debug)]
pub struct ImportReport {
    /// Effective imported database name (after `--as-db`).
    pub database: String,
    /// Server-wide access entries the artifact carries, restored and
    /// verified (`root://`, `fn://`, `compiler://`).
    pub access_settings: Vec<String>,
    /// Portable items observed in the artifact.
    pub items: u64,
    /// Artifact size in bytes.
    pub bytes: u64,
    /// False for an idempotent retry of an already-published target.
    pub published: bool,
    /// `commit_tx` batch commits issued by the record-load stage (0 for an
    /// idempotent retry, which does not load records).
    pub tx_commits: u64,
    /// Highest staged bytes observed at any flush decision point (0 for
    /// an idempotent retry).
    pub peak_staged_bytes: u64,
    /// Peak projected bytes buffered before sending chunks to workers.
    pub peak_unsent_bytes: u64,
}

/// Offline import. Not cancel-safe as a future: the caller must retain and
/// join this future (the CLI does), signalling cancellation with the token.
/// The lock is held for the whole run and removed only after the stage
/// discard/publish outcome is resolved (RAII drop at function exit).
///
/// New imports require an absent or empty target. Non-empty targets are handled
/// only by `retry_existing`, which verifies the existing import receipt rather
/// than merging a second database catalog. Thus there is no pre-existing
/// destination namespace to compare with an incoming `--as-db` name.
pub async fn import(
    args: LogicalImportArgs,
    cancel: CancellationToken,
) -> Result<ImportReport, LogicalImportError> {
    import_inner(args, cancel, None, None, None).await
}

#[doc(hidden)]
pub async fn import_with_boundary(
    args: LogicalImportArgs,
    cancel: CancellationToken,
    boundary: CommitBoundary,
) -> Result<ImportReport, LogicalImportError> {
    import_inner(args, cancel, Some(boundary), None, None).await
}

/// Test-only parallel-load fault injection: the repository named here fails
/// its chunk load after its stream is consumed; the whole import must abort,
/// nothing is published, and the stage is discarded exactly as today.
#[doc(hidden)]
pub async fn import_with_parallel_fault(
    args: LogicalImportArgs,
    cancel: CancellationToken,
    fault_repo: String,
) -> Result<ImportReport, LogicalImportError> {
    import_inner(args, cancel, None, Some(fault_repo), None).await
}

/// Test-only seam for deterministic late-replacement regressions: a callback
/// the driver runs AFTER the input re-verification (first import) or after
/// the retry preflight (retry path), so a test can swap the artifact file at
/// exactly that moment. The import must then refuse, never publish.
#[doc(hidden)]
pub type LateArtifactReplace = Box<dyn FnOnce() + Send>;

#[doc(hidden)]
pub async fn import_with_late_replace(
    args: LogicalImportArgs,
    cancel: CancellationToken,
    late_replace: LateArtifactReplace,
) -> Result<ImportReport, LogicalImportError> {
    import_inner(args, cancel, None, None, Some(late_replace)).await
}

async fn import_inner(
    args: LogicalImportArgs,
    cancel: CancellationToken,
    boundary: Option<CommitBoundary>,
    fault: Option<String>,
    mut late_replace: Option<LateArtifactReplace>,
) -> Result<ImportReport, LogicalImportError> {
    // Reject the reserved-name override before acquiring the sibling lock;
    // the broken ordering leaves a stale lock behind.
    if let Some(name) = args.as_db.as_deref() {
        reject_reserved_name(name)?;
    }
    // Exclusive ownership BEFORE the target is inspected.
    let lock = ImportLock::acquire(&args.target)?;
    progress("lock acquired");
    if let Some(report) = retry_existing(&args, &cancel, &mut late_replace).await? {
        drop(lock);
        return Ok(report);
    }
    let preflight_started = phase_begin("preflight");
    let preflight_result = Preflight::run(&args.input, &args, &cancel);
    let preflight_outcome = outcome_of(preflight_result.as_ref().err());
    let preflight = match preflight_result {
        Ok(preflight) => preflight,
        Err(error) => {
            phase(
                "preflight",
                preflight_started,
                &format!("outcome={preflight_outcome}"),
            );
            return Err(error);
        }
    };
    phase(
        "preflight",
        preflight_started,
        &format!("outcome={preflight_outcome}"),
    );
    // Reject the effective destination name (override or artifact source)
    // before any stage is created.
    reject_reserved_name(args.as_db.as_deref().unwrap_or(&preflight.database.name))?;
    progress(&format!(
        "preflight verified: {} identities, {} repositories, {} tables",
        preflight.identities.len(),
        preflight.repos.len(),
        preflight.tables.len()
    ));
    prepare_target_name(&args.target)?;
    let stage = ImportStage::prepare(&args.target)?;
    let outcome = import_into_stage(
        &stage,
        &args,
        &preflight,
        &cancel,
        boundary,
        fault,
        late_replace,
    )
    .await;
    match outcome {
        Ok(report) => {
            let publish_started = phase_begin("publish");
            let published = stage.publish(&args.target, &cancel).await;
            phase(
                "publish",
                publish_started,
                &format!(
                    "outcome={} {}",
                    outcome_of(published.as_ref().err()),
                    args.target.display()
                ),
            );
            match published {
                Ok(()) => {
                    drop(lock);
                    progress(&format!("published {}", args.target.display()));
                    Ok(report)
                }
                Err(e) => Err(e),
            }
        }
        Err(e) => {
            // The staged engines were dropped on the error path (and flushed
            // before that); wait for their detached flusher tasks to release
            // the stage's fjall locks so the discard's remove cannot hit a
            // locked file on Windows. Fail closed: discard aborted on timeout.
            let close_started = phase_begin("close_wait");
            let released = wait_offline_stores_released(stage.path())
                .await
                .map_err(|locked| {
                    LogicalImportError::Stage(format!(
                        "staged stores still locked before discard: {}",
                        locked
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                });
            phase(
                "close_wait",
                close_started,
                &format!(
                    "stage=discard outcome={}",
                    outcome_of(released.as_ref().err())
                ),
            );
            released?;
            stage.discard()?;
            Err(e)
        }
    }
}

async fn import_into_stage(
    stage: &ImportStage,
    args: &LogicalImportArgs,
    preflight: &Preflight,
    cancel: &CancellationToken,
    boundary: Option<super::load::record::CommitBoundary>,
    fault: Option<String>,
    late_replace: Option<LateArtifactReplace>,
) -> Result<ImportReport, LogicalImportError> {
    let loaded = stage_load::run(
        stage.path(),
        &args.input,
        preflight,
        args,
        cancel,
        boundary,
        fault,
    )
    .await?;
    // Test seam: the artifact file is replaced AFTER the input
    // re-verification that closes the load phase, before validation and
    // the receipt-hash reread below.
    if let Some(late_replace) = late_replace {
        late_replace();
    }
    let db_name = loaded.db_name.clone();
    progress(&format!("loaded into stage as database '{db_name}'"));
    // Durability invariant (design §4.2): every repository's buffers — all
    // tables, the buffer-TTL ones included — are flushed and waited on
    // BEFORE the staged engine is dropped, the receipt is sealed and the
    // stage is published. Records that only lived in a membuffer would
    // otherwise vanish with the engine's memory and the published directory
    // would silently miss them.
    let flush_started = phase_begin("final_flush");
    let flushed =
        loaded.home.flush_all_waiting().await.map_err(|e| {
            LogicalImportError::Stage(format!("cannot flush the staged database: {e}"))
        });
    phase(
        "final_flush",
        flush_started,
        &format!(
            "records={} outcome={}",
            loaded.records,
            outcome_of(flushed.as_ref().err())
        ),
    );
    flushed?;
    // Handle-lifecycle invariant: every handle the import opened (the staged
    // engine, its repositories and the user directory) is closed and dropped
    // BEFORE the publish rename, exactly once per instance — no database may
    // survive a publish or the next open of the directory fails on the lock.
    drop(loaded.home);
    // Deterministic close: the loading engine's detached flusher tasks may
    // still hold the stage's fjall locks (users subdir included); wait until
    // every store is lock-free BEFORE the fresh validation open, so the open
    // can never race a live store. Fail closed on timeout.
    let close_started = phase_begin("close_wait");
    let released = wait_offline_stores_released(stage.path())
        .await
        .map_err(|locked| {
            LogicalImportError::Stage(format!(
                "staged stores still locked after drop: {}",
                locked
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        });
    phase(
        "close_wait",
        close_started,
        &format!(
            "stage=validation outcome={}",
            outcome_of(released.as_ref().err())
        ),
    );
    released?;
    // Stage validation reads from a FRESH open of the staged directory, so
    // "validation passed" can never again mean "the loading engine still had
    // the records in memory".
    let reopen_started = phase_begin("staging_reopen");
    let reopen = ShamirDb::init(SystemStoreConfig::Fjall(
        stage.path().join("shamir_db_meta.redb"),
    ))
    .await
    .map_err(|e| LogicalImportError::Stage(format!("cannot re-open the staged engine: {e}")));
    phase(
        "staging_reopen",
        reopen_started,
        &format!("outcome={}", outcome_of(reopen.as_ref().err())),
    );
    let reopened = reopen?;
    let validate_started = phase_begin("validate");
    let validated = validate::run(&reopened, preflight, &db_name, &loaded.owner_ids, cancel).await;
    phase(
        "validate",
        validate_started,
        &format!(
            "records={} outcome={}",
            loaded.records,
            outcome_of(validated.as_ref().err())
        ),
    );
    validated?;
    drop(reopened);
    // Deterministic close (root-cause fix for the Windows rename): wait until
    // every staged store (shamir_db + users) is lock-free BEFORE the stamp,
    // receipt and publish — the rename below can never hit a locked file.
    let close_started = phase_begin("close_wait");
    let released = wait_offline_stores_released(stage.path())
        .await
        .map_err(|locked| {
            LogicalImportError::Stage(format!(
                "staged stores still locked after validation: {}",
                locked
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        });
    phase(
        "close_wait",
        close_started,
        &format!(
            "stage=receipt outcome={}",
            outcome_of(released.as_ref().err())
        ),
    );
    let epoch = match inspect(stage.path()) {
        StampState::Valid(stamp) => stamp.format_epoch(),
        _ => {
            return Err(LogicalImportError::Stage(
                "staged format stamp is unreadable after load".into(),
            ))
        }
    };
    let hash_started = phase_begin("receipt_hash");
    let hashed = artifact_sha256(&args.input, cancel);
    phase(
        "receipt_hash",
        hash_started,
        &format!(
            "bytes={} outcome={}",
            preflight.report.bytes,
            outcome_of(hashed.as_ref().err())
        ),
    );
    let artifact_digest = hashed?;
    // Whole-artifact guard: the post-validate reread must equal the digest
    // the preflight stream computed. A difference means the artifact was
    // replaced after the input re-verification; refuse BEFORE the receipt
    // is written and the target is published.
    if artifact_digest != preflight.artifact_sha256 {
        return Err(LogicalImportError::InputChanged);
    }
    let receipt = Receipt {
        artifact_sha256: hex(&artifact_digest),
        source_db: preflight.database.name.clone(),
        imported_db: loaded.db_name.clone(),
        schema_only: args.schema_only,
        format_epoch: epoch,
        generator: format!(
            "shamir-server logical-import v{}",
            env!("CARGO_PKG_VERSION")
        ),
    };
    receipt.write(stage.path())?;
    if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    // (The flush-and-drop above already ran: see the durability invariant.)
    Ok(ImportReport {
        database: db_name,
        access_settings: access_names(preflight),
        items: preflight.report.items,
        bytes: preflight.report.bytes,
        published: true,
        tx_commits: loaded.tx_commits,
        peak_staged_bytes: loaded.peak_staged_bytes,
        peak_unsent_bytes: loaded.peak_unsent_bytes,
    })
}

/// End a retry only when the stores it opened are released, whatever came of
/// it; the first cause stays the answer.
pub(super) async fn finish_retry(
    validation: Result<(), LogicalImportError>,
    release: impl std::future::Future<Output = Result<(), Vec<std::path::PathBuf>>>,
) -> Result<(), LogicalImportError> {
    let released = release.await;
    match validation {
        Err(first) => Err(first),
        Ok(()) => released.map_err(|locked| {
            LogicalImportError::Receipt(format!(
                "target stores still locked after validation: {}",
                locked
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }),
    }
}

/// The failed twin of [`finish_retry`]: `cause`, once the stores are released.
async fn fail_retry(cause: LogicalImportError, target: &Path) -> LogicalImportError {
    let _ = wait_offline_stores_released(target).await;
    cause
}

/// A complete existing target is accepted ONLY when its receipt matches the
/// artifact digest and effective options AND an integrity check passes
/// (readable format stamp, engine re-opens, content still equals the
/// artifact). Anything else is a typed refusal — never an overwrite.
async fn retry_existing(
    args: &LogicalImportArgs,
    cancel: &CancellationToken,
    late_replace: &mut Option<LateArtifactReplace>,
) -> Result<Option<ImportReport>, LogicalImportError> {
    let meta = match std::fs::symlink_metadata(&args.target) {
        Ok(meta) => meta,
        Err(_) => return Ok(None),
    };
    if !meta.is_dir() {
        return Err(LogicalImportError::Target(format!(
            "target {} exists and is not a directory",
            args.target.display()
        )));
    }
    let mut entries = std::fs::read_dir(&args.target).map_err(|e| {
        LogicalImportError::Target(format!(
            "cannot inspect existing target {}: {e}",
            args.target.display()
        ))
    })?;
    match entries.next() {
        Some(entry) => {
            entry.map_err(|e| {
                LogicalImportError::Target(format!(
                    "cannot inspect existing target {}: {e}",
                    args.target.display()
                ))
            })?;
        }
        None => return Ok(None),
    }
    let preflight_started = phase_begin("preflight");
    let preflight_result = Preflight::run(&args.input, args, cancel);
    let preflight_outcome = outcome_of(preflight_result.as_ref().err());
    let preflight = match preflight_result {
        Ok(preflight) => preflight,
        Err(error) => {
            phase(
                "preflight",
                preflight_started,
                &format!("stage=retry outcome={preflight_outcome}"),
            );
            return Err(error);
        }
    };
    phase(
        "preflight",
        preflight_started,
        &format!("stage=retry outcome={preflight_outcome}"),
    );
    let db_name = args
        .as_db
        .clone()
        .unwrap_or_else(|| preflight.database.name.clone());
    reject_reserved_name(&db_name)?;
    let receipt = match Receipt::read(&args.target)? {
        Some(receipt) => receipt,
        None => {
            return Err(LogicalImportError::Receipt(format!(
                "target {} exists without a {RECEIPT_NAME} receipt",
                args.target.display()
            )))
        }
    };
    // Test seam (retry path): the artifact is replaced right before the
    // target validation.
    if let Some(late_replace) = late_replace.take() {
        late_replace();
    }
    if !receipt.matches(
        &hex(&preflight.artifact_sha256),
        &preflight.database.name,
        &db_name,
        args.schema_only,
    ) {
        return Err(LogicalImportError::Receipt(format!(
            "target {} was imported from a different artifact or options",
            args.target.display()
        )));
    }
    progress("complete target with matching receipt; re-validating");
    let _maintenance =
        shamir_sync::durability::maintenance_lock::acquire(&args.target).map_err(|error| {
            LogicalImportError::Lock(format!(
                "target {} is busy with server or maintenance activity: {error}",
                args.target.display()
            ))
        })?;
    match inspect_gate(&args.target, &EpochPolicy::compiled())
        .map_err(|error| LogicalImportError::Receipt(format!("target format stamp: {error}")))?
    {
        StampOutcome::Unchanged => {}
        _ => {
            return Err(LogicalImportError::Receipt(format!(
                "target {} does not carry a current format stamp",
                args.target.display()
            )))
        }
    }
    let owner_ids = match target_owner_ids(&args.target, &preflight) {
        Ok(owner_ids) => owner_ids,
        Err(cause) => return Err(fail_retry(cause, &args.target).await),
    };
    let home = match ShamirDb::init(SystemStoreConfig::Fjall(
        args.target.join("shamir_db_meta.redb"),
    ))
    .await
    {
        Ok(home) => home,
        Err(error) => {
            let cause =
                LogicalImportError::Receipt(format!("cannot re-open the target engine: {error}"));
            return Err(fail_retry(cause, &args.target).await);
        }
    };
    let validate_started = phase_begin("validate");
    let validated = validate::run(&home, &preflight, &db_name, &owner_ids, cancel)
        .await
        .map_err(|error| match error {
            LogicalImportError::Cancelled => LogicalImportError::Cancelled,
            other => LogicalImportError::Receipt(format!(
                "target no longer matches the artifact: {other}"
            )),
        });
    phase(
        "validate",
        validate_started,
        &format!(
            "stage=retry outcome={}",
            outcome_of(validated.as_ref().err())
        ),
    );
    drop(home);
    // Deterministic close: the published target must be lock-free when this
    // returns — test helpers and later runs re-open it immediately.
    let close_started = phase_begin("close_wait");
    let released = finish_retry(validated, wait_offline_stores_released(&args.target)).await;
    phase(
        "close_wait",
        close_started,
        &format!(
            "stage=retry outcome={}",
            outcome_of(released.as_ref().err())
        ),
    );
    let epoch = match inspect(stage.path()) {
        StampState::Valid(stamp) => stamp.format_epoch(),
        _ => {
            return Err(LogicalImportError::Stage(
                "staged format stamp is unreadable after load".into(),
            ))
        }
    };
    let hash_started = phase_begin("receipt_hash");
    let hashed = artifact_sha256(&args.input, cancel);
    phase(
        "receipt_hash",
        hash_started,
        &format!(
            "stage=retry bytes={} outcome={}",
            preflight.report.bytes,
            outcome_of(hashed.as_ref().err())
        ),
    );
    let artifact_digest = hashed?;
    // Whole-artifact guard (retry path): the reread must equal the digest
    // the retry preflight stream computed, before the run reports success.
    if artifact_digest != preflight.artifact_sha256 {
        return Err(LogicalImportError::InputChanged);
    }
    ImportStage::sync_existing_target(&args.target)?;
    Ok(Some(ImportReport {
        database: db_name,
        access_settings: access_names(&preflight),
        items: preflight.report.items,
        bytes: preflight.report.bytes,
        published: false,
        tx_commits: 0,
        peak_staged_bytes: 0,
        peak_unsent_bytes: 0,
    }))
}

/// The retry re-derives the owner-name → principal64 map from the target's
/// user directory (`list_all` includes disabled imported identities; the
/// `lookup_by_name` auth path stays closed by design).
fn target_owner_ids(
    target: &Path,
    preflight: &Preflight,
) -> Result<BTreeMap<String, u64>, LogicalImportError> {
    let directory = FjallUserDirectory::open(target.join("users"))
        .map_err(|e| LogicalImportError::Receipt(format!("cannot read target users: {e}")))?;
    let listed = directory
        .list_all()
        .map_err(|e| LogicalImportError::Receipt(format!("cannot list target users: {e}")))?;
    let mut by_name: BTreeMap<&str, u64> = BTreeMap::new();
    for (id, state) in &listed {
        by_name.insert(state.username.as_str(), *id);
    }
    let mut owners = BTreeMap::new();
    for name in preflight.identities.keys() {
        let id = by_name.get(name.as_str()).copied().ok_or_else(|| {
            LogicalImportError::Receipt(format!("target user directory lost identity '{name}'"))
        })?;
        owners.insert(name.clone(), id);
    }
    Ok(owners)
}

/// Raw 32-byte SHA-256 over the whole artifact file (streamed, bounded by
/// the cancellation reader); hex is applied only where a digest is stored
/// or matched against a receipt.
fn artifact_sha256(
    input: &Path,
    cancel: &CancellationToken,
) -> Result<[u8; 32], LogicalImportError> {
    let file = open_source_file(input)?;
    let mut hasher = sha2::Sha256::new();
    let mut reader = CancelledRead::new(file, cancel.clone());
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut chunk).map_err(|error| {
            if cancel.is_cancelled() {
                LogicalImportError::Cancelled
            } else {
                error.into()
            }
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&chunk[..read]);
    }
    Ok(hasher.finalize().into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn access_names(preflight: &Preflight) -> Vec<String> {
    preflight
        .access
        .iter()
        .map(|setting| setting.resource().to_owned())
        .collect()
}

fn progress(message: &str) {
    let _ = writeln!(std::io::stderr(), "logical-import: {message}");
}

/// `outcome=ok|error|cancelled` for a fallible phase line: a
/// `LogicalImportError::Cancelled` maps to `cancelled`, any other `Err` to
/// `error`, `None` to `ok`. Printed BEFORE the result propagates.
fn outcome_of(err: Option<&LogicalImportError>) -> &'static str {
    match err {
        None => "ok",
        Some(LogicalImportError::Cancelled) => "cancelled",
        Some(_) => "error",
    }
}

/// Phase names the driver can be inside of, indexed by the active-phase
/// register so a killed import still names the phase that was running
/// (the end-of-phase `LOGICAL_IMPORT_PHASE` line is only printed when a
/// phase completes, so a timeout kill loses it today).
const PHASES: [&str; 12] = [
    "preflight",
    "init",
    "definitions",
    "record_load",
    "interner_persist",
    "input_reverify",
    "final_flush",
    "close_wait",
    "staging_reopen",
    "validate",
    "receipt_hash",
    "publish",
];

/// 1 + index into [`PHASES`]; 0 = between phases. Written only at the rare
/// phase transitions, never per record, so a plain atomic is enough.
static ACTIVE_PHASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Record the start of a named phase: returns the start instant `phase`
/// measures, and leaves the phase name readable by
/// [`active_import_phase`] even if the process is killed mid-phase.
/// A new attempt's `preflight` begin also clears the slowest-phase note
/// (see [`SLOWEST_PHASE_MS`]).
pub(crate) fn phase_begin(name: &'static str) -> Instant {
    let index = PHASES
        .iter()
        .position(|known| *known == name)
        .map_or(0, |index| index + 1);
    ACTIVE_PHASE.store(index, std::sync::atomic::Ordering::Relaxed);
    if index == 1 {
        SLOWEST_PHASE_MS.store(0, std::sync::atomic::Ordering::Relaxed);
        SLOWEST_PHASE_INDEX.store(0, std::sync::atomic::Ordering::Relaxed);
    }
    Instant::now()
}

/// The import phase the driver last began and has not completed, for
/// failure-only diagnostics: a budget-timeout kill can name the phase
/// that was running instead of only the total.
#[doc(hidden)]
pub fn active_import_phase() -> Option<&'static str> {
    let index = ACTIVE_PHASE.load(std::sync::atomic::Ordering::Relaxed);
    PHASES.get(index.checked_sub(1)?).copied()
}

/// Phase timing line: single-line, no secrets. Mirrors `progress` but with
/// a machine-readable `LOGICAL_IMPORT_PHASE phase=<name> elapsed_ms=<ms>
/// <extras>` shape so CI logs can pin per-phase budgets.
pub(super) fn phase(phase: &str, started: Instant, extras: &str) {
    let elapsed_ms = started.elapsed().as_millis();
    ACTIVE_PHASE.store(0, std::sync::atomic::Ordering::Relaxed);
    if let Some(index) = PHASES.iter().position(|known| *known == phase) {
        note_phase_ms(index + 1, elapsed_ms.min(u128::from(u64::MAX)) as u64);
    }
    // Best-effort: a closed stderr must not panic the progress line away.
    let _ = if extras.is_empty() {
        writeln!(
            std::io::stderr(),
            "LOGICAL_IMPORT_PHASE phase={phase} elapsed_ms={elapsed_ms}"
        )
    } else {
        writeln!(
            std::io::stderr(),
            "LOGICAL_IMPORT_PHASE phase={phase} elapsed_ms={elapsed_ms} {extras}"
        )
    };
}

/// Elapsed ms of the slowest completed internal phase of the current import
/// attempt (0 = none yet). Reset when a new attempt's preflight begins;
/// written only at phase ends, so a plain atomic is enough.
static SLOWEST_PHASE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 1 + index into [`PHASES`] of that slowest phase (0 = none yet).
static SLOWEST_PHASE_INDEX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The slowest-phase selection itself, factored out of [`phase`] so the
/// choice is testable without waiting real time. Strictly greater wins:
/// an equal later phase does not displace the earlier one.
fn note_phase_ms(index: usize, elapsed_ms: u64) {
    let best = SLOWEST_PHASE_MS.load(std::sync::atomic::Ordering::Relaxed);
    if elapsed_ms > best {
        SLOWEST_PHASE_MS.store(elapsed_ms, std::sync::atomic::Ordering::Relaxed);
        SLOWEST_PHASE_INDEX.store(index, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The slowest completed internal phase of the current import attempt
/// (name, elapsed ms), for the budget test's elapsed-time assertion — the
/// totals name only the outer test phases, not which import phase was the
/// slow one. `None` before the first phase of the attempt completes.
#[doc(hidden)]
pub fn slowest_import_phase() -> Option<(&'static str, u128)> {
    let index = SLOWEST_PHASE_INDEX.load(std::sync::atomic::Ordering::Relaxed);
    if index == 0 {
        return None;
    }
    let ms = SLOWEST_PHASE_MS.load(std::sync::atomic::Ordering::Relaxed);
    Some((PHASES[index - 1], u128::from(ms)))
}

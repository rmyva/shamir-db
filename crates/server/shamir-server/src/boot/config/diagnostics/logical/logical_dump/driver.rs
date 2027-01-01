use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, bail, Error, Result};
use shamir_db::engine::db_instance::logical_export::{LogicalExport, MaintenanceGate};
use shamir_db::{DbError, ShamirDb};
use shamir_server_security::user_directory::FjallUserDirectory;
use shamir_sync::format_stamp::{inspect, StampState};
use shamir_sync::replication_seed::{
    preflight_artifact_size, verify_dump, DatabaseItem, DumpReport, DumpScope, DumpWriter,
    Durability, EncryptionMode, LogicalDumpHeader, LogicalValue, MaintenanceOpen, PortableItem,
    RecordItem, RepositoryEngine, RepositoryItem, RepositoryVersion, SectionInventory, SectionKind,
    SettingKey, TableItem,
};
use shamir_types::types::value::QueryValue;
use tokio_util::sync::CancellationToken;

use super::definitions::{unsupported_definition_owner, REFUSED_DEFINITION_FAMILIES};
use super::progress::{byte_counter, ByteCounter, CheckedIo};
use super::projection::{
    fields, logical_table_refusal, record_value, rename_provenance,
    repository_has_default_durability, resource, text, Projection, LEFT_OUT, LEFT_OUT_JOURNAL,
};
use super::sorting::{
    checkpoint, next_item, spawn_chunk_sorter, ChunkMerger, ChunkQueue, RECORDS_CHUNK_BYTES,
    RECORDS_CHUNK_RECORDS, RUN_AHEAD_CHUNKS,
};
use super::staging::Stage;

/// Online observability only. The offline CLI keeps its stderr lines; a live
/// export job must never write to stderr and instead receives these events.
/// The last observed event tells the caller which phase failed: everything
/// before [`ExportProgress::Verifying`] is ordinary writing (staging,
/// catalogue projection, section emission); `Verifying` covers the verifier
/// and everything after it is post-verify (health check, publication).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExportProgress {
    ItemWritten {
        /// Frame bytes written since the previous item event (writer
        /// counter delta, including framing).
        bytes: u64,
    },
    SectionFinished(SectionKind),
    Verifying,
    /// Something the artifact deliberately does not carry.
    LeftOut(&'static str),
}

/// Observer for a live export. Implementations must be `Send` (the job runs
/// on a spawned task) and use interior mutability to record events; the
/// offline path ignores it and keeps stderr.
pub(crate) trait ExportObserver: Send + Sync {
    fn on_export_progress(&self, event: ExportProgress);
}

/// Offline stderr reporter: best-effort, never panics on a closed stderr.
struct StderrObserver;

impl ExportObserver for StderrObserver {
    fn on_export_progress(&self, event: ExportProgress) {
        let _ = match event {
            ExportProgress::ItemWritten { .. } => {
                writeln!(std::io::stderr(), "logical-export item frame written")
            }
            ExportProgress::SectionFinished(section) => {
                writeln!(
                    std::io::stderr(),
                    "logical-export section {section:?} complete"
                )
            }
            ExportProgress::Verifying => {
                writeln!(std::io::stderr(), "logical-export verifying artifact")
            }
            ExportProgress::LeftOut(what) => writeln!(std::io::stderr(), "logical-export {what}"),
        };
    }
}

/// Where the export takes its identity projection from: the offline command
/// opens the user directory under `data_dir` itself, the live job reuses the
/// server's already-opened directory handle.
pub(crate) enum SecuritySource<'a> {
    OfflineDataDir(&'a Path),
    LiveDirectory(Option<Arc<FjallUserDirectory>>),
}

pub(crate) type PublishCallback<'a> = dyn Fn(&Path) -> Result<()> + Send + Sync + 'a;

/// Context for artifact production shared by the offline command and the
/// online export job. The caller owns the maintenance gate/snapshots and has
/// already captured `reader`; this function never takes a gate, opens the
/// data directory, or calls `check_seed_catalogue()` (that flushes live
/// state and stays offline-only, in [`export`]).
///
/// `on_publish`, when present, is the live publication protocol: a
/// synchronous, non-async callback invoked exactly once after trailer
/// verification with the staging directory path. The runner performs its
/// final cancel/deadline check inside the callback and commits under its own
/// record lock via [`super::staging::publish_live_stage`]; the commit point
/// is a single atomic no-replace rename. After the rename succeeds the
/// complete, verified artifact is irrevocably published. A subsequent Unix
/// final-directory-sync failure is logged; the artifact is retained and
/// publication is not retried.
/// `None` keeps the default offline publication (`publish_stage(stage,
/// &args.output)` right after a final checkpoint). `live` selects the live
/// `.shamir-export-` stage prefix that export-root cleanup recognizes;
/// offline keeps `.logical-export-`.
pub(crate) struct LiveExport<'a> {
    pub reader: &'a LogicalExport<'a>,
    pub security: SecuritySource<'a>,
    pub args: &'a LogicalExportArgs,
    pub epoch: Option<u32>,
    pub live: bool,
    pub cancel: &'a CancellationToken,
    pub deadline: std::time::Instant,
    pub observer: &'a dyn ExportObserver,
    pub on_publish: Option<&'a PublishCallback<'a>>,
    /// Offline only: the open handle the caller retains so the
    /// pre-publication catalogue health check can run inside the freeze. The
    /// live job passes `None` and performs no background health probe.
    pub offline_home: Option<&'a ShamirDb>,
}

/// Coarse, static failure categories for the online export job.
/// Classification is structural only: the cancellation token, the deadline
/// clock, and typed markers carried in the anyhow chain — never by matching
/// formatted error text. No variant carries a filesystem path, a secret, or
/// peer-supplied text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LiveExportFailure {
    /// The caller's cancellation token fired.
    Cancelled,
    /// The caller's deadline has passed.
    DeadlineExceeded,
    /// Creating the attempt-owned staging directory failed.
    StageIo,
    /// Coarse catch-all for failures during artifact production: writer
    /// frames, spill sorter, engine read cursors.
    WriterIo,
    /// Verifying the staged artifact (size preflight or verifier) failed.
    VerifierIo,
    /// An explicit projection/refusal abort: unsupported catalogue family,
    /// feature, scope, or record value. The artifact was never published.
    UnsupportedProjection,
}

/// Structural marker for an explicit projection refusal, tagged at each
/// refuse site. Never matched by formatted text.
#[derive(Debug)]
struct UnsupportedProjectionTag;

impl Display for UnsupportedProjectionTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("logical-export unsupported projection")
    }
}

impl std::error::Error for UnsupportedProjectionTag {}

/// Refuse with the exact offline message plus a typed marker in the chain.
fn unsupported(message: impl Display) -> Error {
    Error::new(UnsupportedProjectionTag).context(message.to_string())
}

/// Structural marker for the phase an I/O failure occurred in.
#[derive(Clone, Copy, Debug)]
struct PhaseTag(&'static str);

const PHASE_STAGE: &str = "logical-export staging";
const PHASE_VERIFY: &str = "logical-export verification";

impl Display for PhaseTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for PhaseTag {}

fn tagged<T>(result: Result<T>, phase: &'static str) -> Result<T> {
    result.map_err(|error| error.context(PhaseTag(phase)))
}

/// Classify a caught failure into a coarse static category for the wire.
/// Cancel/deadline dominate; the rest is decided by typed markers only.
pub(crate) fn classify_export_failure(
    error: Error,
    cancel: &CancellationToken,
    deadline: std::time::Instant,
) -> LiveExportFailure {
    if cancel.is_cancelled() {
        return LiveExportFailure::Cancelled;
    }
    if std::time::Instant::now() >= deadline {
        return LiveExportFailure::DeadlineExceeded;
    }
    if error.downcast_ref::<UnsupportedProjectionTag>().is_some() {
        return LiveExportFailure::UnsupportedProjection;
    }
    match error.downcast_ref::<PhaseTag>() {
        Some(PhaseTag(PHASE_STAGE)) => LiveExportFailure::StageIo,
        Some(PhaseTag(PHASE_VERIFY)) => LiveExportFailure::VerifierIo,
        _ => LiveExportFailure::WriterIo,
    }
}

pub(crate) const REFUSED_DEFINITION_FAMILIES: [&'static str; 4] =
    ["functions", "validators", "function_folders", "groups"];

/// Initial lossless subset: Fjall repositories with default durability, plain
/// unbound/index-free tables, and unambiguous scalar/map records. Unsupported
/// definitions or values abort, never omit.
#[derive(Clone, Debug, clap::Args)]
pub struct LogicalExportArgs {
    #[arg(long)]
    pub db: String,
    #[arg(long)]
    pub output: PathBuf,
    #[arg(long)]
    pub repo: Option<String>,
    #[arg(long, requires = "repo")]
    pub table: Option<String>,
    #[arg(long)]
    pub schema_only: bool,
    /// Reserved guest-artifact scope; explicitly refused in this first subset.
    #[arg(long)]
    pub include_artifacts: bool,
}

/// Offline only; does not construct a server or spawn an export worker.
/// cancel-safe: NO during MaintenanceOpen recovery — caller must retain and
/// join this future (the CLI does), signalling cancellation with the token.
/// After recovery, attempt-owned staging and maintenance admission are RAII;
/// publication is synchronous and has no cancellation point after it.
pub async fn export(
    data_dir: &Path,
    args: &LogicalExportArgs,
    cancel: CancellationToken,
) -> Result<DumpReport> {
    if args.table.is_some() && args.repo.is_none() {
        bail!("--table requires --repo");
    }
    if args.include_artifacts {
        bail!("--include-artifacts is unsupported: guest functions/modules are not implemented");
    }
    // Only the reserved inventory is refused: a database on disk under a name that is merely not portable (a device name, a trailing dot) stays exportable.
    if shamir_db::is_reserved_db_name(&args.db) {
        return Err(anyhow::Error::from(DbError::Validation(format!(
            "database name '{}' is reserved by the server",
            args.db
        ))));
    }
    checkpoint(&cancel).await?;
    // Keep ownership through verification and publication. Opening/recovery is
    // deliberately not raced with ctrl-c: detached recovery must not lose lock.
    let opened = MaintenanceOpen::open(data_dir).await?;
    let source_epoch = match inspect(data_dir) {
        StampState::Valid(stamp) if stamp.created_by().adopted != Some(true) => {
            Some(u32::try_from(stamp.format_epoch())?)
        }
        StampState::Valid(_) | StampState::Absent { .. } => None,
        _ => bail!("logical-export source stamp became unreadable"),
    };
    let db = opened
        .db
        .get_db(&args.db)
        .ok_or_else(|| anyhow!("logical-export database not found"))?;
    // All cold initialization/repair is before the freeze. init_seed already
    // bounded the complete catalogue; this also opens its table read handles.
    opened.db.check_seed_catalogue().await?;
    for name in db.list_repos() {
        if opened.db.read_quarantine_reason(&args.db, &name).is_some() {
            bail!("logical-export repository '{name}' is quarantined (resync_required)");
        }
        let repo = db
            .get_repo(&name)
            .ok_or_else(|| anyhow!("repository disappeared"))?;
        if repo.has_rename_in_doubt() {
            bail!("logical-export repository has table rename in doubt");
        }
        for name in repo.list_table_names() {
            repo.get_table(&name).await?;
        }
    }
    let data_dir = data_dir.to_owned();
    let args = args.clone();
    let home = opened.db.clone();
    let deadline = CheckedIo::<File>::deadline();
    let gate = MaintenanceGate::default();
    let result = gate
        .with_freeze(move |guard| {
            Box::pin(async move {
                let work = async {
                    let reader = home
                        .system_store()
                        .capture_logical_export(&db, guard)
                        .await?;
                    let observer = StderrObserver;
                    // Offline only: the catalogue health probe runs inside
                    // write_live_export, after verification and before the
                    // final checkpoint/publication.
                    write_live_export(LiveExport {
                        reader: &reader,
                        security: SecuritySource::OfflineDataDir(&data_dir),
                        args: &args,
                        epoch: source_epoch,
                        live: false,
                        cancel: &cancel,
                        deadline,
                        observer: &observer,
                        on_publish: None,
                        offline_home: Some(&home),
                    })
                    .await
                }
                .await;
                work.map_err(|e: anyhow::Error| DbError::Validation(format!("{e:#}")))
            })
        })
        .await?;
    Ok(result)
}

/// Shared artifact production. cancel-safe per the offline contract; on
/// failure the caller classifies with [`classify_export_failure`], which
/// decides structurally from the token, the clock, and typed markers.
/// Publication stays synchronous and never replaces an existing artifact.
pub(crate) async fn write_live_export(ctx: LiveExport<'_>) -> Result<DumpReport> {
    let LiveExport {
        reader,
        security,
        args,
        epoch,
        live,
        cancel,
        deadline,
        observer,
        on_publish,
        offline_home,
    } = ctx;
    checkpoint(cancel).await?;
    if reader.has_schema_migration_history().await? {
        if live {
            return Err(unsupported(
                "logical-export cannot preserve schema migration history; a nonempty system journal blocks live export",
            ));
        }
        observer.on_export_progress(ExportProgress::LeftOut(LEFT_OUT_JOURNAL));
    }
    observer.on_export_progress(ExportProgress::LeftOut(LEFT_OUT));
    let mut security = match security {
        SecuritySource::OfflineDataDir(data_dir) => Projection::new(data_dir)?,
        SecuritySource::LiveDirectory(directory) => Projection::from_directory(directory),
    };
    let stage = tagged(
        if live {
            Stage::for_live(&args.output)
        } else {
            Stage::new(&args.output)
        },
        PHASE_STAGE,
    )?;
    let mut repos = BTreeMap::new();
    let mut tables = BTreeMap::new();
    let mut database = None;
    let mut settings = BTreeMap::new();
    let mut metadata_bytes = 0;
    // Stream system rows through closed allowlists. Refuse unsupported global
    // definitions conservatively: this cut does not yet compute their closure.
    let mut database_identities: BTreeMap<String, String> = BTreeMap::new();
    let mut database_rows = reader.catalogue_rows("databases").await?;
    while let Some(page) = database_rows.next_page().await? {
        checkpoint(cancel).await?;
        for (_, row) in page {
            if let (Some(name), Some(identity)) = (
                row.get("name").and_then(QueryValue::as_str),
                row.get("identity").and_then(QueryValue::as_str),
            ) {
                database_identities.insert(identity.to_owned(), name.to_owned());
            }
        }
    }
    for family in [
        "databases",
        "repositories",
        "tables",
        "settings",
        "functions",
        "validators",
        "function_folders",
        "groups",
    ] {
        let mut rows = reader.catalogue_rows(family).await?;
        while let Some(page) = rows.next_page().await? {
            checkpoint(cancel).await?;
            for (_, row) in page {
                if REFUSED_DEFINITION_FAMILIES.contains(&family) {
                    if unsupported_definition_owner(
                        family,
                        &row,
                        args.db.as_str(),
                        &database_identities,
                    )? {
                        return Err(unsupported(format!(
                            "logical-export unsupported catalogue family '{family}': reference/security closure is not implemented"
                        )));
                    }
                    continue;
                }
                if family == "settings" {
                    let key = text(&row, "key")?;
                    let kind = match key {
                        "root_meta" => SettingKey::RootMeta,
                        "fn_namespace_meta" => SettingKey::FunctionNamespaceMeta,
                        "wasm_compiler_meta" => SettingKey::CompilerMeta,
                        _ => {
                            return Err(unsupported(format!(
                                "logical-export cannot carry the stored setting '{key}'"
                            )))
                        }
                    };
                    let item = security.setting(&args.db, key, kind, &row)?;
                    if settings.insert(key.to_owned(), item).is_some() {
                        bail!("duplicate setting");
                    }
                    continue;
                }
                let db_field = if family == "databases" {
                    "name"
                } else {
                    "db_name"
                };
                if text(&row, db_field)? != args.db {
                    continue;
                }
                match family {
                    "databases" => {
                        // `identity` is the node-local database identity; it is
                        // not exported, the importer assigns a new one.
                        fields(
                            &row,
                            &["name", "created_at", "identity", "owner", "group", "mode"],
                            "database",
                        )?;
                        let (owner, group, mode) =
                            security.meta(&row, resource(&args.db, None, None, None))?;
                        if database
                            .replace(DatabaseItem {
                                name: args.db.clone(),
                                owner,
                                group,
                                mode,
                                settings: vec![],
                            })
                            .is_some()
                        {
                            bail!("duplicate database");
                        }
                    }
                    "repositories" => {
                        let name = text(&row, "repo_name")?;
                        if args.repo.as_ref().is_some_and(|r| r != name) {
                            continue;
                        }
                        fields(
                            &row,
                            &[
                                "db_name",
                                "repo_name",
                                "engine",
                                "path",
                                "durability",
                                // Local fact about the folders; not exported.
                                "on_disk",
                                "owner",
                                "group",
                                "mode",
                            ],
                            "repository",
                        )?;
                        if !matches!(text(&row, "engine")?, "fjall" | "fjall_raw") {
                            return Err(unsupported(
                                "logical-export supports only persisted Fjall repositories; in-memory/hybrid state is unsupported",
                            ));
                        }
                        if !repository_has_default_durability(row.get("durability")) {
                            return Err(unsupported(
                                "logical-export repository durability overrides are not representable in the initial projection",
                            ));
                        }
                        let (owner, group, mode) =
                            security.meta(&row, resource(&args.db, Some(name), None, None))?;
                        let item = RepositoryItem {
                            name: name.into(),
                            engine: RepositoryEngine::Fjall,
                            durability: Durability::Default,
                            owner,
                            group,
                            mode,
                        };
                        charge(&PortableItem::Repository(item.clone()), &mut metadata_bytes)?;
                        if repos.insert(name.to_owned(), item).is_some() {
                            bail!("duplicate repository");
                        }
                    }
                    "tables" => {
                        let repo = text(&row, "repo_name")?;
                        let name = text(&row, "table_name")?;
                        if args.repo.as_ref().is_some_and(|r| r != repo)
                            || args.table.as_ref().is_some_and(|t| t != name)
                        {
                            continue;
                        }
                        fields(
                            &row,
                            &[
                                "db_name",
                                "repo_name",
                                "table_name",
                                "enable_indexes",
                                "store_id",
                                "rename_from",
                                "rename_from_store_id",
                                "owner",
                                "group",
                                "mode",
                            ],
                            "table (schemas/bindings are unsupported)",
                        )?;
                        // Validated physical provenance of a successfully
                        // renamed table: accepted as input, never projected
                        // (the portable item names the table as it is now).
                        rename_provenance(&row)?;
                        let view = reader.table(repo, name)?;
                        if let Some(reason) = logical_table_refusal(&view).await? {
                            return Err(unsupported(format!("{reason} for '{repo}/{name}'")));
                        }
                        let (buffer_ttl_ms, buffer_settings) =
                            buffer_settings::to_dump(view.buffer_config().await?.as_ref());
                        let enable_indexes = match row.get("enable_indexes") {
                            Some(QueryValue::Bool(v)) => *v,
                            _ => bail!("invalid enable_indexes catalogue field"),
                        };
                        let (owner, group, mode) = security
                            .meta(&row, resource(&args.db, Some(repo), Some(name), None))?;
                        let item = TableItem {
                            repository: repo.into(),
                            name: name.into(),
                            enable_indexes,
                            schema_version: 0,
                            schema: LogicalValue::Null,
                            schema_validator: None,
                            buffer_ttl_ms,
                            buffer_settings,
                            retention: view.retention().await?,
                            owner,
                            group,
                            mode,
                        };
                        charge(&PortableItem::Table(item.clone()), &mut metadata_bytes)?;
                        if tables
                            .insert((repo.to_owned(), name.to_owned()), item)
                            .is_some()
                        {
                            bail!("duplicate table");
                        }
                    }
                    _ => return Err(unsupported("unsupported catalogue family")),
                }
            }
        }
    }
    let mut database = database.ok_or_else(|| anyhow!("database catalogue row missing"))?;
    database.settings = settings.into_values().collect();
    charge(
        &PortableItem::Database(database.clone()),
        &mut metadata_bytes,
    )?;
    if args.repo.as_ref().is_some_and(|r| !repos.contains_key(r)) {
        bail!("logical-export selected repository not found");
    }
    if args.table.is_some() && tables.is_empty() {
        bail!("logical-export selected table not found");
    }
    let versions: Vec<_> = reader
        .repository_versions()
        .filter(|(r, _)| args.repo.as_ref().is_none_or(|selected| selected == r))
        .map(|(r, v)| RepositoryVersion {
            repository: r.into(),
            version: v,
        })
        .collect();
    if versions.len() != repos.len() || versions.iter().any(|v| !repos.contains_key(&v.repository))
    {
        bail!("logical-export catalogue/engine repository inventory mismatch");
    }
    for repo in repos.keys() {
        let actual: BTreeSet<_> = reader
            .table_names(repo)?
            .into_iter()
            .filter(|t| args.table.as_ref().is_none_or(|selected| selected == t))
            .collect();
        let expected: BTreeSet<_> = tables
            .keys()
            .filter(|(r, _)| r == repo)
            .map(|(_, t)| t.clone())
            .collect();
        if actual != expected {
            bail!("logical-export catalogue/engine table inventory mismatch");
        }
    }
    if tables.keys().any(|(r, _)| !repos.contains_key(r)) {
        bail!("logical-export table has no selected repository");
    }
    // Avoid accepting a blank stub: an empty database is legitimate only after
    // its actual catalogue and engine inventory agreed above.
    let header = LogicalDumpHeader {
        format_version: 1,
        required_features: vec![],
        source_storage_epoch: epoch,
        application_schema_version: None,
        snapshot_instant: u64::try_from(reader.instant().duration_since(UNIX_EPOCH)?.as_millis())?,
        repository_versions: versions,
        scope: DumpScope {
            repository: args.repo.clone(),
            table: args.table.clone(),
            schema_only: args.schema_only,
            include_artifacts: false,
        },
        encryption: EncryptionMode::None,
        sections: SectionKind::ORDERED
            .into_iter()
            .map(|section| SectionInventory {
                section,
                expected_items: if section == SectionKind::End {
                    Some(0)
                } else {
                    None
                },
            })
            .collect(),
    };
    checkpoint(cancel).await?;
    let counter = byte_counter();
    let mut writer = DumpWriter::new(
        CheckedIo::with_counter(stage.create()?, cancel, deadline, counter.clone()),
        header,
    )?;
    for section in SectionKind::ORDERED {
        checkpoint(cancel).await?;
        writer.start_section(section)?;
        match section {
            SectionKind::Identities => {
                for item in security.identities.values() {
                    emit(
                        &mut writer,
                        &counter,
                        observer,
                        &PortableItem::Identity(item.clone()),
                        cancel,
                    )
                    .await?;
                }
            }
            SectionKind::Database => {
                emit(
                    &mut writer,
                    &counter,
                    observer,
                    &PortableItem::Database(database.clone()),
                    cancel,
                )
                .await?
            }
            SectionKind::Repositories => {
                for item in repos.values() {
                    emit(
                        &mut writer,
                        &counter,
                        observer,
                        &PortableItem::Repository(item.clone()),
                        cancel,
                    )
                    .await?;
                }
            }
            SectionKind::Tables => {
                for item in tables.values() {
                    emit(
                        &mut writer,
                        &counter,
                        observer,
                        &PortableItem::Table(item.clone()),
                        cancel,
                    )
                    .await?;
                }
            }
            SectionKind::Acls => {
                for item in security.acls.values() {
                    emit(
                        &mut writer,
                        &counter,
                        observer,
                        &PortableItem::Acl(item.clone()),
                        cancel,
                    )
                    .await?;
                }
            }
            SectionKind::Records if !args.schema_only => {
                for (repo, table) in tables.keys() {
                    dump_table_records(
                        reader,
                        repo,
                        table,
                        &mut writer,
                        RecordExportArgs {
                            stage: stage.path(),
                            counter: &counter,
                            observer,
                            cancel,
                            chunk_records: RECORDS_CHUNK_RECORDS,
                            chunk_bytes: RECORDS_CHUNK_BYTES,
                        },
                    )
                    .await?;
                }
            }
            _ => {} // Unsupported families were explicitly refused above.
        }
        checkpoint(cancel).await?;
        writer.end_section()?;
        observer.on_export_progress(ExportProgress::SectionFinished(section));
    }
    checkpoint(cancel).await?;
    let (file, _total_bytes) = writer.finish()?.into_parts();
    file.sync_all()?;
    drop(file); // Windows: verifier must never read a writer-held file.
    checkpoint(cancel).await?;
    observer.on_export_progress(ExportProgress::Verifying);
    let report = tagged(
        (|| {
            let input = File::open(stage.path().join("dump"))?;
            preflight_artifact_size(input.metadata()?.len())?;
            Ok(verify_dump(CheckedIo::new(input, cancel, deadline))?)
        })(),
        PHASE_VERIFY,
    )?;
    checkpoint(cancel).await?;
    // Offline only (the live job performs no background health probe inside
    // the freeze): run the catalogue health check after verification but
    // before the final checkpoint and publication, so a verified artifact is
    // published only by a healthy source.
    if let Some(home) = offline_home {
        home.check_seed_catalogue()
            .await
            .map_err(|e: DbError| anyhow!("{e}"))?;
    }
    // Final checkpoint before publication; publication itself is synchronous
    // with no async point after it. Once the no-clobber link commits, no
    // failure is reported for the completed artifact: the only possible error
    // is the explicit "published, retained" directory-sync durability error.
    checkpoint(cancel).await?;
    match on_publish {
        Some(publish) => publish(stage.path())?,
        None => stage.publish(&args.output)?,
    }
    Ok(report)
}

async fn emit(
    writer: &mut DumpWriter<CheckedIo<File>>,
    counter: &ByteCounter,
    observer: &dyn ExportObserver,
    item: &PortableItem,
    cancel: &CancellationToken,
) -> Result<()> {
    checkpoint(cancel).await?;
    let before = counter.load(Ordering::Relaxed);
    writer.write_item(item)?;
    let bytes = counter.load(Ordering::Relaxed).saturating_sub(before);
    observer.on_export_progress(ExportProgress::ItemWritten { bytes });
    Ok(())
}

/// Environment of [`dump_table_records`]: stage dir, counter, observer, cancel, chunk bounds.
pub(super) struct RecordExportArgs<'a> {
    pub stage: &'a Path,
    pub counter: &'a ByteCounter,
    pub observer: &'a dyn ExportObserver,
    pub cancel: &'a CancellationToken,
    pub chunk_records: usize,
    pub chunk_bytes: usize,
}

/// Parallel chunked record export of one table. The snapshot cursor is
/// consumed serially — the cursor itself IS the one-snapshot guarantee, and
/// its contiguous runs are the chunks — and each chunk is handed to a
/// bounded sorter worker. Completed chunk outputs are consumed PROGRESSIVELY,
/// in submission order, while the cursor keeps reading: as soon as a
/// submission returns a finished chunk it is absorbed into a [`ChunkMerger`]
/// run ladder and its file handles and tempdir are released, so at most
/// [`RUN_AHEAD_CHUNKS`] chunk workers run ahead of the writer and at most one
/// completed output is pending at any time. The source cursor order is NOT
/// canonical (engine API: "cursor order is NOT canonical"), so chunks cannot
/// be emitted directly; the merger folds them into one strictly
/// raw-key-ordered run with the spill sorter's duplicate refusal at every
/// merge, so the emitted record frames are identical to the serial
/// single-sorter export of the same snapshot, with at most two files open
/// per merge. Memory stays bounded: each in-flight worker holds one chunk of
/// at most `chunk_records` rows / `chunk_bytes` projected bytes. Every
/// failure path joins all remaining workers before returning, and the
/// merger's staging tempdir is dropped (handles and files closed) on both
/// success and error.
pub(super) async fn dump_table_records(
    reader: &LogicalExport<'_>,
    repo: &str,
    table: &str,
    writer: &mut DumpWriter<CheckedIo<File>>,
    args: RecordExportArgs<'_>,
) -> Result<()> {
    let RecordExportArgs {
        stage,
        counter,
        observer,
        cancel,
        chunk_records,
        chunk_bytes,
    } = args;
    let mut rows = reader.records(repo, table).await?;
    let mut queue = ChunkQueue::new(RUN_AHEAD_CHUNKS);
    let merge_dir = tempfile::Builder::new()
        .prefix("chunk-merge-")
        .tempdir_in(stage)?;
    let mut merger = ChunkMerger::new(merge_dir.path());
    let mut pending: Vec<(Vec<u8>, PortableItem)> = Vec::new();
    let mut pending_bytes = 0usize;
    let mut failure: Option<Error> = None;
    let mut eof = false;
    // Rows already fetched but not yet consumed. A chunk boundary (`flush`)
    // only submits the pending chunk; the rest of the current page stays
    // buffered here and is consumed before the next page is fetched, so no
    // snapshot row is ever dropped.
    let mut page: std::vec::IntoIter<(bytes::Bytes, QueryValue)> = Vec::new().into_iter();
    while !eof {
        let mut flush = false;
        if failure.is_none() {
            loop {
                let row = match page.next() {
                    Some(row) => Some(row),
                    None => match rows.next_page().await {
                        Ok(Some(fetched)) => {
                            page = fetched.into_iter();
                            page.next()
                        }
                        Ok(None) => {
                            eof = true;
                            None
                        }
                        Err(error) => {
                            failure =
                                Some(Error::new(error).context("logical-export record cursor"));
                            eof = true;
                            None
                        }
                    },
                };
                let Some((key, value)) = row else {
                    break;
                };
                if failure.is_none() {
                    if let Err(error) = checkpoint(cancel).await {
                        failure = Some(error.context("logical-export checkpoint"));
                    }
                }
                let projected = if failure.is_none() {
                    match record_value(&value) {
                        Ok(value) => Some(value),
                        Err(error) => {
                            failure = Some(error.context(UnsupportedProjectionTag));
                            None
                        }
                    }
                } else {
                    None
                };
                if failure.is_some() {
                    eof = true;
                    pending.clear();
                    pending_bytes = 0;
                    break;
                }
                pending_bytes += key.len() + query_value_bytes(&value);
                let item = PortableItem::Record(RecordItem {
                    repository: repo.to_owned(),
                    table: table.to_owned(),
                    raw_key: key.to_vec(),
                    value: projected.expect("projected value present"),
                });
                pending.push((key.to_vec(), item));
                flush = pending.len() >= chunk_records || pending_bytes >= chunk_bytes;
                if flush {
                    break;
                }
            }
        } else {
            eof = true;
        }
        if flush || (eof && !pending.is_empty()) {
            let chunk = std::mem::take(&mut pending);
            pending_bytes = 0;
            if failure.is_none() {
                match queue
                    .submit(|| spawn_chunk_sorter(stage.to_path_buf(), chunk, cancel.clone()))
                    .await
                {
                    // A completed chunk from the worker the submission
                    // displaced: absorb it now, progressively, while the
                    // cursor keeps reading.
                    Ok(Some(sorted)) => {
                        if let Err(error) = merger.absorb(sorted, cancel).await {
                            failure.get_or_insert(error.context("logical-export chunk merge"));
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
        }
    }
    if let Some(failure) = failure {
        // Join every in-flight chunk worker before returning so none of them
        // writes into the stage after the caller discarded it.
        queue.discard().await;
        return Err(failure);
    }
    // Drain the remaining workers in submission order, absorbing each chunk
    // as it completes. `pop` joins every remaining worker before surfacing a
    // failure.
    loop {
        match queue.pop().await {
            Ok(Some(sorted)) => {
                if let Err(error) = merger.absorb(sorted, cancel).await {
                    queue.discard().await;
                    return Err(error.context("logical-export chunk merge"));
                }
            }
            Ok(None) => break,
            Err(error) => return Err(error),
        }
    }
    if let Err(error) = checkpoint(cancel).await {
        return Err(error.context("logical-export checkpoint"));
    }
    // Stream the single merged run out to the container writer.
    if let Some(mut file) = merger.finish(cancel).await? {
        while let Some(item) = next_item(&mut file)? {
            checkpoint(cancel).await?;
            emit(writer, counter, observer, &item, cancel).await?;
        }
    }
    Ok(())
}

/// Rough projected byte size of a record value, used only to bound a chunk's
/// memory before its canonical encoding happens inside the sorter worker.
fn query_value_bytes(value: &QueryValue) -> usize {
    match value {
        QueryValue::Null | QueryValue::Bool(_) => 1,
        QueryValue::Int(_) | QueryValue::F64(_) => 8,
        QueryValue::Str(text) => text.len(),
        QueryValue::Bin(bytes) => bytes.len(),
        QueryValue::List(items) => items.iter().map(query_value_bytes).sum(),
        QueryValue::Map(fields) => fields
            .iter()
            .map(|(key, value)| key.len() + query_value_bytes(value))
            .sum(),
        _ => 16,
    }
}

fn charge(item: &PortableItem, total: &mut usize) -> Result<()> {
    *total = total
        .checked_add(shamir_sync::replication_seed::encode_canonical(item)?.len())
        .ok_or_else(|| anyhow!("metadata size overflow"))?;
    if *total > 8 * 1024 * 1024 {
        bail!("logical-export scoped metadata exceeds 8 MiB");
    }
    Ok(())
}

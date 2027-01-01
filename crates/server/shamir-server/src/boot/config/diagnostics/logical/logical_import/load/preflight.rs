//! Preflight: verify the whole artifact and cross-check the coherence the
//! verifier does not. No mutation. Runs the landed verifier over the whole
//! input, then a second streaming pass collects the definition inventory
//! later reused by load and validate — including the per-table record
//! summaries (count + commutative digest) that the validate stage checks
//! against the staged content, so the artifact's Records section is never
//! read a fourth time.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};
use shamir_db::access::ResourcePath;
use shamir_sync::backup::open_source_file;
use shamir_sync::replication_seed::{
    encode_canonical, verify_dump_with_diagnostics, AclItem, DatabaseItem, DumpReader, DumpReport,
    IdentityItem, IdentityKind, LogicalDumpHeader, LogicalValue, PortableItem, RecordItem,
    RecordOrderViolation, RecordOrderViolationKind, RepositoryItem, SettingItem, SettingKey,
    TableItem,
};
use shamir_types::access::{Mode, Perm, PermClass};
use tokio_util::sync::CancellationToken;

use super::super::super::buffer_settings;
use super::super::error::LogicalImportError;
use super::super::reader::CancelledRead;
use super::super::LogicalImportArgs;

/// Definition inventory collected after the verifier and inventory passes match.
pub(crate) struct Preflight {
    pub(crate) report: DumpReport,
    pub(crate) database: DatabaseItem,
    pub(crate) repos: BTreeMap<String, RepositoryItem>,
    pub(crate) tables: BTreeMap<String, TableItem>,
    pub(crate) identities: BTreeMap<String, IdentityItem>,
    /// Server-wide access entries to restore (carried inside the
    /// `DatabaseItem`; only those the source changed).
    pub(crate) access: Vec<AccessSetting>,
    /// Per-table record summaries of the artifact, computed during the
    /// same stream as the inventory. Valid at validate time because the
    /// input is proven unchanged between here and there (full import:
    /// `verify_input_unchanged`; idempotent retry: the receipt digest).
    pub(crate) records: BTreeMap<String, RecordSummary>,
    /// Whole-artifact SHA-256 over exactly the bytes consumed by inventory;
    /// the driver compares it for later loads, validation and retry.
    pub(crate) artifact_sha256: [u8; 32],
}

/// Streaming per-table summary of one side of the validate comparison:
/// record count and a commutative digest (sum of per-record hashes over
/// raw key + canonical value), so no whole table is held in memory and
/// record order does not matter.
#[derive(Default, Clone)]
pub(crate) struct RecordSummary {
    pub(crate) count: u64,
    pub(crate) digest: u64,
}

pub(crate) fn record_digest(key: &[u8], value: &LogicalValue) -> Result<u64, LogicalImportError> {
    let canonical =
        encode_canonical(value).map_err(|e| LogicalImportError::Validation(format!("{e}")))?;
    let mut hasher = Sha256::new();
    hasher.update(key);
    hasher.update(&canonical);
    let digest: [u8; 8] = hasher.finalize()[..8]
        .try_into()
        .expect("sha256 yields at least 8 bytes");
    Ok(u64::from_le_bytes(digest))
}

pub(crate) struct AccessSetting {
    pub(crate) kind: SettingKey,
    pub(crate) owner: Option<String>,
    pub(crate) mode: u16,
}

impl AccessSetting {
    pub(crate) fn path(&self) -> ResourcePath {
        match self.kind {
            SettingKey::RootMeta => ResourcePath::Root,
            SettingKey::FunctionNamespaceMeta => ResourcePath::FunctionNamespace,
            SettingKey::CompilerMeta => ResourcePath::WasmCompiler,
        }
    }

    pub(crate) fn resource(&self) -> &'static str {
        resource_name(self.kind)
    }

    /// Key of the row in the system settings table.
    pub(crate) fn stored_key(&self) -> &'static str {
        match self.kind {
            SettingKey::RootMeta => "root_meta",
            SettingKey::FunctionNamespaceMeta => "fn_namespace_meta",
            SettingKey::CompilerMeta => "wasm_compiler_meta",
        }
    }
}

fn resource_name(kind: SettingKey) -> &'static str {
    match kind {
        SettingKey::RootMeta => "root://",
        SettingKey::FunctionNamespaceMeta => "fn://",
        SettingKey::CompilerMeta => "compiler://",
    }
}

impl Preflight {
    /// Full verifier pass and an inventory pass; require both to read the same bytes.
    pub(crate) fn run(
        input: &Path,
        args: &LogicalImportArgs,
        cancel: &CancellationToken,
    ) -> Result<Self, LogicalImportError> {
        Self::run_with_between_passes(input, args, cancel, || {})
    }

    fn run_with_between_passes(
        input: &Path,
        args: &LogicalImportArgs,
        cancel: &CancellationToken,
        between_passes: impl FnOnce(),
    ) -> Result<Self, LogicalImportError> {
        let mut verified_hasher = Sha256::new();
        let verified_file =
            open_source_file(input).map_err(shamir_sync::replication_seed::SeedError::from)?;
        let verified_size = verified_file
            .metadata()
            .map_err(shamir_sync::replication_seed::SeedError::from)?
            .len();
        shamir_sync::replication_seed::preflight_artifact_size(verified_size)
            .map_err(LogicalImportError::Artifact)?;
        let report = verify_dump_with_diagnostics(HashingRead {
            inner: verified_file,
            hasher: &mut verified_hasher,
        })
        .map_err(|error| verification_error(error, cancel))?;
        let verified_sha256: [u8; 32] = verified_hasher.finalize().into();
        check_header(&report.header, args)?;
        between_passes();

        let mut inventory = Inventory::default();
        let mut hasher = Sha256::new();
        let file = open_source_file(input).map_err(|_| changed_or_cancelled(cancel))?;
        let mut reader = DumpReader::new(CancelledRead::new(
            HashingRead {
                inner: file,
                hasher: &mut hasher,
            },
            cancel.clone(),
        ))
        .map_err(|error| artifact(error, cancel))?;
        let mut records = 0u64;
        let mut record_summaries: BTreeMap<String, RecordSummary> = BTreeMap::new();
        while let Some(item) = reader
            .next_item()
            .map_err(|error| artifact(error, cancel))?
        {
            match item {
                PortableItem::Identity(identity) => inventory.identity(identity)?,
                PortableItem::Database(database) => inventory.database(database)?,
                PortableItem::Repository(repo) => inventory.repo(repo)?,
                PortableItem::Table(table) => inventory.table(table)?,
                PortableItem::Acl(acl) => inventory.acl(acl)?,
                PortableItem::Record(record) => {
                    records += 1;
                    inventory.record(&record)?;
                    let summary = record_summaries
                        .entry(format!("{}/{}", record.repository, record.table))
                        .or_default();
                    summary.count += 1;
                    summary.digest = summary
                        .digest
                        .wrapping_add(record_digest(&record.raw_key, &record.value)?);
                }
                PortableItem::PortableSchema(_)
                | PortableItem::Validator(_)
                | PortableItem::Function(_)
                | PortableItem::GuestWasmModule(_)
                | PortableItem::Binding(_)
                | PortableItem::IndexDescriptor(_) => {
                    return Err(LogicalImportError::Preflight(
                        "artifact carries schemas, validators, functions, guest modules, \
                         bindings or index descriptors (unsupported)"
                            .into(),
                    ));
                }
            }
        }
        drop(reader);
        let artifact_sha256: [u8; 32] = hasher.finalize().into();
        if artifact_sha256 != verified_sha256 {
            return Err(LogicalImportError::InputChanged);
        }
        if report.header.scope.schema_only && records > 0 {
            return Err(LogicalImportError::Preflight(
                "schema-only artifact carries record items".into(),
            ));
        }
        inventory.finish(report, record_summaries, artifact_sha256)
    }

    #[cfg(test)]
    pub(crate) fn run_with_between_passes_for_test(
        input: &Path,
        args: &LogicalImportArgs,
        cancel: &CancellationToken,
        between_passes: impl FnOnce(),
    ) -> Result<(), LogicalImportError> {
        Self::run_with_between_passes(input, args, cancel, between_passes).map(|_| ())
    }
}

#[cfg(test)]
pub(crate) fn preflight_between_passes_for_test(
    input: &Path,
    args: &LogicalImportArgs,
    cancel: &CancellationToken,
    between_passes: impl FnOnce(),
) -> Result<(), LogicalImportError> {
    Preflight::run_with_between_passes_for_test(input, args, cancel, between_passes)
}

struct HashingRead<'a, R: Read> {
    inner: R,
    hasher: &'a mut Sha256,
}

impl<R: Read> Read for HashingRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buf)?;
        if read > 0 {
            self.hasher.update(&buf[..read]);
        }
        Ok(read)
    }
}

#[derive(Default)]
struct Inventory {
    database: Option<DatabaseItem>,
    repos: BTreeMap<String, RepositoryItem>,
    tables: BTreeMap<String, TableItem>,
    identities: BTreeMap<String, IdentityItem>,
    acls: BTreeMap<Vec<String>, AclItem>,
}

impl Inventory {
    fn identity(&mut self, identity: IdentityItem) -> Result<(), LogicalImportError> {
        if self.identities.len() >= 4096 {
            return Err(refuse("identity inventory exceeds the scoped 4096 limit"));
        }
        if identity.kind != IdentityKind::User || !identity.disabled_on_import {
            return Err(refuse(format!(
                "identity '{}' is not a disabled user identity",
                identity.logical_name
            )));
        }
        if self
            .identities
            .insert(identity.logical_name.clone(), identity)
            .is_some()
        {
            return Err(refuse("duplicate identity in artifact"));
        }
        Ok(())
    }

    fn database(&mut self, database: DatabaseItem) -> Result<(), LogicalImportError> {
        if database.group.is_some() {
            return Err(refuse("database has group ACL metadata (unsupported)"));
        }
        check_mode("database", database.mode)?;
        if self.database.replace(database).is_some() {
            return Err(refuse("duplicate database item in artifact"));
        }
        Ok(())
    }

    fn repo(&mut self, repo: RepositoryItem) -> Result<(), LogicalImportError> {
        if repo.group.is_some() {
            return Err(refuse(format!(
                "repository '{}' has group ACL metadata (unsupported)",
                repo.name
            )));
        }
        check_mode(&repo.name, repo.mode)?;
        if self.repos.insert(repo.name.clone(), repo).is_some() {
            return Err(refuse("duplicate repository in artifact"));
        }
        Ok(())
    }

    fn table(&mut self, table: TableItem) -> Result<(), LogicalImportError> {
        if table.schema_version != 0 || table.schema_validator.is_some() {
            return Err(refuse(format!(
                "table '{}/{}' carries an application schema version or validator (unsupported)",
                table.repository, table.name
            )));
        }
        if table.group.is_some() || table.schema != LogicalValue::Null {
            return Err(refuse(format!(
                "table '{}/{}' has group ACL metadata or a schema (unsupported)",
                table.repository, table.name
            )));
        }
        let key = format!("{}/{}", table.repository, table.name);
        check_mode(&key, table.mode)?;
        buffer_settings::from_dump(table.buffer_ttl_ms, table.buffer_settings)
            .map_err(|e| refuse(format!("table '{key}': {e}")))?;
        if let Some(retention) = &table.retention {
            retention
                .validate()
                .map_err(|e| refuse(format!("table '{key}': {e}")))?;
        }
        if self.tables.insert(key.clone(), table).is_some() {
            return Err(refuse("duplicate table in artifact"));
        }
        Ok(())
    }

    fn acl(&mut self, acl: AclItem) -> Result<(), LogicalImportError> {
        if self.acls.len() >= 4096 {
            return Err(refuse("ACL inventory exceeds the scoped 4096 limit"));
        }
        if !acl.grants.is_empty() {
            return Err(refuse("ACL carries grants (unsupported)"));
        }
        if acl.group.is_some() {
            return Err(refuse("ACL has group metadata (unsupported)"));
        }
        let key = vec![
            acl.resource.database.clone(),
            acl.resource.repository.clone().unwrap_or_default(),
            acl.resource.table.clone().unwrap_or_default(),
            acl.resource.object.clone().unwrap_or_default(),
        ];
        if self.acls.insert(key, acl).is_some() {
            return Err(refuse("duplicate ACL resource in artifact"));
        }
        Ok(())
    }

    fn record(&mut self, record: &RecordItem) -> Result<(), LogicalImportError> {
        if record.raw_key.len() != 16 {
            return Err(refuse(format!(
                "record key for '{}/{}' is {} bytes, not the 16-byte record id",
                record.repository,
                record.table,
                record.raw_key.len()
            )));
        }
        if !self
            .tables
            .contains_key(&format!("{}/{}", record.repository, record.table))
        {
            return Err(refuse(format!(
                "record refers to unexported table '{}/{}'",
                record.repository, record.table
            )));
        }
        Ok(())
    }

    /// Cross-section coherence: every table's repository is exported, every
    /// ownership/ACL owner name resolves to an exported identity, and every
    /// access setting can be restored.
    fn finish(
        self,
        report: DumpReport,
        records: BTreeMap<String, RecordSummary>,
        artifact_sha256: [u8; 32],
    ) -> Result<Preflight, LogicalImportError> {
        let database = self
            .database
            .ok_or_else(|| refuse("artifact has no database item"))?;
        for table in self.tables.values() {
            if !self.repos.contains_key(&table.repository) {
                return Err(refuse(format!(
                    "table '{}/{}' refers to unexported repository",
                    table.repository, table.name
                )));
            }
        }
        let access = access_settings(&database.settings)?;
        validate_acls(&database, &self.repos, &self.tables, &access, &self.acls)?;
        let mut owners = BTreeSet::new();
        push_owner(&mut owners, database.owner.as_deref());
        for setting in &access {
            push_owner(&mut owners, setting.owner.as_deref());
        }
        for repo in self.repos.values() {
            push_owner(&mut owners, repo.owner.as_deref());
        }
        for table in self.tables.values() {
            push_owner(&mut owners, table.owner.as_deref());
        }
        for acl in self.acls.values() {
            push_owner(&mut owners, acl.owner.as_deref());
        }
        for owner in owners {
            if !self.identities.contains_key(&owner) {
                return Err(refuse(format!(
                    "ACL owner '{owner}' is not an exported identity"
                )));
            }
        }
        Ok(Preflight {
            report,
            database,
            repos: self.repos,
            tables: self.tables,
            identities: self.identities,
            access,
            records,
            artifact_sha256,
        })
    }
}

/// Every optional ACL entry must resolve to exactly one portable definition;
/// partial ACL sections are valid, but a supplied row cannot point outside
/// the selected database/repository/table/setting inventory or disagree with
/// the corresponding owner and mode.
pub(super) fn validate_acls(
    database: &DatabaseItem,
    repos: &BTreeMap<String, RepositoryItem>,
    tables: &BTreeMap<String, TableItem>,
    settings: &[AccessSetting],
    acls: &BTreeMap<Vec<String>, AclItem>,
) -> Result<(), LogicalImportError> {
    for acl in acls.values() {
        if acl.resource.database != database.name {
            return Err(refuse(format!(
                "ACL resource database '{}' does not match artifact database '{}'",
                acl.resource.database, database.name
            )));
        }
        let expected = match (
            acl.resource.repository.as_deref(),
            acl.resource.table.as_deref(),
            acl.resource.object.as_deref(),
        ) {
            (None, None, None) => Some((&database.owner, database.mode, "database".to_owned())),
            (Some(repo), None, None) => repos
                .get(repo)
                .map(|item| (&item.owner, item.mode, format!("repository '{repo}'"))),
            (Some(repo), Some(table), None) => {
                let key = format!("{repo}/{table}");
                tables
                    .get(&key)
                    .filter(|item| item.repository == repo && item.name == table)
                    .map(|item| (&item.owner, item.mode, format!("table '{key}'")))
            }
            (None, None, Some(object)) => settings
                .iter()
                .find(|setting| setting.stored_key() == object)
                .map(|setting| (&setting.owner, setting.mode, format!("setting '{object}'"))),
            _ => None,
        };
        let Some((owner, mode, resource)) = expected else {
            return Err(refuse(
                "ACL resource does not resolve to an exported database, repository, table or setting",
            ));
        };
        if acl.owner.as_ref() != owner.as_ref() || acl.mode != mode {
            return Err(refuse(format!(
                "ACL metadata for {resource} does not match its owner and mode"
            )));
        }
    }
    Ok(())
}

/// Refuses, before any mutation, a duplicate entry, a shape the exporter
/// does not emit and a value the server would not store.
fn access_settings(settings: &[SettingItem]) -> Result<Vec<AccessSetting>, LogicalImportError> {
    let mut access: Vec<AccessSetting> = Vec::new();
    for entry in settings {
        let resource = resource_name(entry.key);
        let malformed = || refuse(format!("malformed or duplicate {resource} setting"));
        let LogicalValue::Map(fields) = &entry.value else {
            return Err(malformed());
        };
        let member = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value)
        };
        let owner = match member("owner") {
            Some(LogicalValue::Null) => None,
            Some(LogicalValue::Str(name)) => Some(name.clone()),
            _ => return Err(malformed()),
        };
        let mode = match member("mode") {
            Some(LogicalValue::Int(mode)) => u16::try_from(*mode).map_err(|_| malformed())?,
            _ => return Err(malformed()),
        };
        check_mode(resource, mode)?;
        if member("group") != Some(&LogicalValue::Null)
            || fields.len() != 3
            || access.iter().any(|seen| seen.kind == entry.key)
        {
            return Err(malformed());
        }
        // The server refuses to store such a root entry.
        if entry.key == SettingKey::RootMeta
            && owner.is_some()
            && !Mode::is_set(mode, PermClass::Owner, Perm::Execute)
        {
            return Err(refuse(
                "root:// setting would leave its owner without the execute bit (unrestorable)",
            ));
        }
        access.push(AccessSetting {
            kind: entry.key,
            owner,
            mode,
        });
    }
    Ok(access)
}

/// The same bound the exporter applies.
fn check_mode(what: &str, mode: u16) -> Result<(), LogicalImportError> {
    if mode <= 0o7777 {
        Ok(())
    } else {
        Err(refuse(format!(
            "'{what}' carries an unsupported mode {mode:#o}"
        )))
    }
}

fn push_owner(owners: &mut BTreeSet<String>, owner: Option<&str>) {
    if let Some(owner) = owner {
        owners.insert(owner.to_owned());
    }
}

fn check_header(
    header: &LogicalDumpHeader,
    args: &LogicalImportArgs,
) -> Result<(), LogicalImportError> {
    if !header.required_features.is_empty() {
        return Err(refuse(format!(
            "artifact requires unsupported features: {:?}",
            header.required_features
        )));
    }
    if header.application_schema_version.is_some() {
        return Err(refuse(
            "artifact carries an application schema version (unsupported)",
        ));
    }
    if header.scope.include_artifacts {
        return Err(refuse(
            "artifact was exported with guest-artifact scope (unsupported)",
        ));
    }
    if header.scope.schema_only != args.schema_only {
        return Err(refuse(format!(
            "--schema-only={} does not match the artifact scope (schema_only={})",
            args.schema_only, header.scope.schema_only
        )));
    }
    Ok(())
}

fn verification_error(
    error: shamir_sync::replication_seed::DumpVerificationError,
    cancel: &CancellationToken,
) -> LogicalImportError {
    if cancel.is_cancelled() {
        return LogicalImportError::Cancelled;
    }
    if let Some(violation) = error.record_order_violation {
        return order_refusal(*violation);
    }
    LogicalImportError::Artifact(error.source)
}

fn order_refusal(violation: RecordOrderViolation) -> LogicalImportError {
    match violation.kind {
        RecordOrderViolationKind::Duplicate => LogicalImportError::DuplicateRecordKey {
            repository: escape_diagnostic(&violation.repository),
            table: escape_diagnostic(&violation.table),
            key_preview: escape_key(&violation.raw_key_preview),
            raw_key_len: violation.raw_key_len,
        },
        RecordOrderViolationKind::OutOfOrder => LogicalImportError::OutOfOrderRecordKey {
            repository: escape_diagnostic(&violation.repository),
            table: escape_diagnostic(&violation.table),
            key_preview: escape_key(&violation.raw_key_preview),
            raw_key_len: violation.raw_key_len,
        },
    }
}

fn escape_key(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut preview, byte| {
        let _ = write!(preview, "\\x{byte:02x}");
        preview
    })
}

fn escape_diagnostic(value: &str) -> String {
    let mut escaped = String::new();
    for character in value.chars().take(128) {
        if character.is_control() {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    if value.chars().count() > 128 {
        escaped.push_str("...");
    }
    escaped
}

fn changed_or_cancelled(cancel: &CancellationToken) -> LogicalImportError {
    if cancel.is_cancelled() {
        LogicalImportError::Cancelled
    } else {
        LogicalImportError::InputChanged
    }
}

fn artifact(
    error: shamir_sync::replication_seed::SeedError,
    cancel: &CancellationToken,
) -> LogicalImportError {
    if cancel.is_cancelled() {
        LogicalImportError::Cancelled
    } else {
        LogicalImportError::Artifact(error)
    }
}

fn refuse(reason: impl std::fmt::Display) -> LogicalImportError {
    LogicalImportError::Preflight(reason.to_string())
}

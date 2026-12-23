use futures::StreamExt;
use shamir_collections::TFxSet;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use super::event::{
    decode_event_row, event_row, JournalEvent, JournalEventInput, JournalEventKind,
    SchemaMigrationContext, JOURNAL_RECORD_VERSION,
};
use super::history::{validate_history, MigrationHistory};
use super::identity::DatabaseIdentity;
use super::journal_records::{corrupt, decode_control, fence_conflict, validate_control_history};
use super::step::SchemaMigrationStep;
use crate::access::Actor;
use crate::query::batch::BatchError;
use crate::query::filter::{Filter, FilterValue};
use crate::query::read::ReadQuery;
use crate::query::write::{InsertOp, UpdateOp};
use crate::query::TableRef;
use crate::shamir_db::system_store::store::{
    dval_from_qv, record_idmsgpack, TABLE_SCHEMA_MIGRATION_EVENTS,
};
use crate::shamir_db::system_store::SystemStore;
use crate::{DbError, DbResult};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationMetadata,
};

/// Record kind proven by a `record_key` routing prefix, never `record_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordRoute {
    Control {
        identity: DatabaseIdentity,
    },
    Event {
        identity: DatabaseIdentity,
        /// Key-sequence ROUTING proof: an unparseable suffix makes the row
        /// UNATTRIBUTABLE; `sequence` FIELD drift stays attributable.
        sequence: u64,
    },
}

impl RecordRoute {
    fn identity(&self) -> DatabaseIdentity {
        match self {
            RecordRoute::Control { identity } | RecordRoute::Event { identity, .. } => *identity,
        }
    }
    fn record_type(&self) -> &'static str {
        match self {
            RecordRoute::Control { .. } => "control",
            RecordRoute::Event { .. } => "event",
        }
    }
    fn canonical_key(&self) -> String {
        match self {
            RecordRoute::Control { identity } => format!("control/{identity}"),
            RecordRoute::Event { identity, sequence } => format!("event/{identity}/{sequence}"),
        }
    }
}

/// Parse the routing identity out of a stored `record_key`; `Err` means the
/// row is UNATTRIBUTABLE. The respelling check rejects non-canonical keys.
fn record_key_routing(record_key: &str) -> Result<RecordRoute, String> {
    let route = if let Some(identity) = record_key.strip_prefix("control/") {
        identity
            .parse::<DatabaseIdentity>()
            .map(|identity| RecordRoute::Control { identity })
            .map_err(|error| format!("control record_key carries an invalid identity: {error}"))?
    } else {
        let Some(rest) = record_key.strip_prefix("event/") else {
            return Err("record_key is neither control/ nor event/ routed".into());
        };
        let Some((identity, sequence)) = rest.rsplit_once('/') else {
            return Err("event record_key has no sequence suffix".into());
        };
        let identity = identity
            .parse::<DatabaseIdentity>()
            .map_err(|error| format!("event record_key carries an invalid identity: {error}"))?;
        let sequence = sequence.parse::<u64>().map_err(|error| {
            format!("event record_key sequence suffix cannot match a valid key: {error}")
        })?;
        if sequence == 0 {
            return Err("event record_key sequence is zero".into());
        }
        RecordRoute::Event { identity, sequence }
    };
    // Canonical spelling only: the key must be exactly the routed form.
    if record_key != route.canonical_key() {
        return Err("record_key is not in canonical routed form".into());
    }
    Ok(route)
}

/// Typed WHOLE-OPEN failure: no partition can own this row.
fn unattributable(row_id: &str, cause: String) -> DbError {
    DbError::SchemaMigrationJournalUnreadable(format!(
        "unattributable schema migration journal record {row_id}: {cause}"
    ))
}

/// Full routing envelope of one row, shared by the open scan and history
/// read. The owning partition must still fully decode and validate the event.
fn row_route(row_id: &str, value: &QueryValue) -> DbResult<RecordRoute> {
    let stored_identity = value
        .get("database_identity")
        .and_then(QueryValue::as_str)
        .ok_or_else(|| unattributable(row_id, "missing or non-string database_identity".into()))?
        .parse::<DatabaseIdentity>()
        .map_err(|error| unattributable(row_id, format!("invalid database_identity: {error}")))?;
    let record_key = value
        .get("record_key")
        .and_then(QueryValue::as_str)
        .ok_or_else(|| unattributable(row_id, "missing or non-string record_key".into()))?;
    let route = record_key_routing(record_key).map_err(|cause| unattributable(row_id, cause))?;
    if route.identity() != stored_identity {
        return Err(unattributable(
            row_id,
            "record_key routing identity contradicts the row's database_identity".into(),
        ));
    }
    Ok(route)
}

#[derive(Clone, Debug)]
pub(super) struct ControlRecord {
    pub(super) row_id: String,
    pub(super) generation: u64,
    pub(super) sequence: u64,
    pub(super) owner: Option<String>,
    pub(super) state: String,
    pub(super) version: u64,
}

impl SystemStore {
    pub async fn schema_migration_identity(&self, database: &str) -> DbResult<DatabaseIdentity> {
        super::ensure_database_identity(self, database).await
    }
    /// Startup-only routing scan, including a complete event decode before
    /// accepting an identity. Ordinary reads still decode only their own rows.
    pub(crate) async fn schema_migration_journal_routed_identities(
        &self,
    ) -> DbResult<Vec<DatabaseIdentity>> {
        if !self.schema_migration_journal_durable() {
            return Ok(Vec::new());
        }
        let table = self.table(TABLE_SCHEMA_MIGRATION_EVENTS).await?;
        let mut identities = TFxSet::default();
        for (row_id, value) in read_journal_partition_records(&table).await? {
            let route = row_route(&row_id, &value)?;
            if let RecordRoute::Event { identity, .. } = route {
                let event = decode_event_row(&row_id, &value).map_err(|error| {
                    unattributable(&row_id, format!("startup routing: {error}"))
                })?;
                if event.database_identity != identity {
                    return Err(unattributable(
                        &row_id,
                        "event payload identity contradicts the row's routed key".into(),
                    ));
                }
            }
            identities.insert(route.identity());
        }
        Ok(identities.into_iter().collect())
    }
    pub async fn read_schema_migration_history(
        &self,
        identity: DatabaseIdentity,
    ) -> DbResult<MigrationHistory> {
        self.require_durable_schema_migration_store()?;
        let table = self.table(TABLE_SCHEMA_MIGRATION_EVENTS).await?;
        let records = read_journal_partition_records(&table).await?;
        let mut rows = Vec::with_capacity(records.len());
        let mut partition_control = None;
        // Route on persisted envelope keys BEFORE any payload decode: A's
        // unreadable event must not block B (§5.3); unroutable rows fail
        // closed for every reader, owned rows are never omitted.
        for (row_id, value) in records {
            let route = row_route(&row_id, &value)?;
            if route.identity() != identity {
                continue;
            }
            let stored_record_type = value
                .get("record_type")
                .and_then(QueryValue::as_str)
                .ok_or_else(|| corrupt(&row_id, "missing or non-string record_type"))?;
            if stored_record_type != route.record_type() {
                return Err(corrupt(
                    &row_id,
                    "record_type contradicts the record_key routing prefix",
                ));
            }
            let record_version = value
                .get("record_version")
                .and_then(QueryValue::as_str)
                .ok_or_else(|| corrupt(&row_id, "missing or non-string record_version"))?
                .parse::<u16>()
                .map_err(|error| corrupt(&row_id, &format!("invalid record_version: {error}")))?;
            if record_version != JOURNAL_RECORD_VERSION {
                return Err(corrupt(
                    &row_id,
                    &format!("unknown mandatory record version {record_version}"),
                ));
            }
            match route {
                RecordRoute::Event {
                    sequence: key_sequence,
                    ..
                } => {
                    let event = decode_event_row(&row_id, &value).map_err(|error| {
                        DbError::SchemaMigrationJournalUnreadable(error.to_string())
                    })?;
                    let routed_identity = route.identity();
                    // Readable payload identity contradicting the routed key
                    // proves no ownership: typed failure, never ignored.
                    if event.database_identity != routed_identity {
                        return Err(unattributable(
                            &row_id,
                            "readable event payload identity contradicts the row's routed key"
                                .into(),
                        ));
                    }
                    if event.event_id
                        != value
                            .get("event_id")
                            .and_then(QueryValue::as_str)
                            .unwrap_or_default()
                        || event.sequence != key_sequence
                        || event.sequence.to_string()
                            != value
                                .get("sequence")
                                .and_then(QueryValue::as_str)
                                .unwrap_or_default()
                    {
                        return Err(corrupt(&row_id, "event payload differs from row envelope"));
                    }
                    rows.push((event, row_id));
                }
                RecordRoute::Control { .. } => {
                    let control = decode_control(&value, &row_id, route.identity(), 0)?;
                    if partition_control
                        .replace((row_id.clone(), control))
                        .is_some()
                    {
                        return Err(corrupt(&row_id, "duplicate partition control record"));
                    }
                }
            }
        }
        let history = validate_history(identity, rows)?;
        match partition_control {
            Some((row_id, control)) => validate_control_history(&control, &history, &row_id)?,
            None if history.last_sequence != 0 => {
                return Err(DbError::SchemaMigrationJournalUnreadable(format!(
                    "schema migration control record missing for non-empty history {identity}"
                )));
            }
            None => {}
        }
        Ok(history)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the boundary-computed checksum is a separate argument"
    )]
    pub async fn acquire_schema_migration_fence(
        &self,
        identity: DatabaseIdentity,
        expected_generation: u64,
        metadata: SchemaMigrationMetadata,
        body: SchemaMigrationBody,
        checksum: [u8; 32],
        recovery: bool,
        context: &SchemaMigrationContext,
    ) -> DbResult<u64> {
        Box::pin(self.acquire_schema_migration_fence_tracked(
            (identity, expected_generation),
            metadata,
            body,
            checksum,
            recovery,
            context,
            &mut |_| {},
        ))
        .await
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "the boundary-computed checksum is a separate argument"
    )]
    pub(in crate::shamir_db) async fn acquire_schema_migration_fence_tracked(
        &self,
        (identity, expected_generation): (DatabaseIdentity, u64),
        metadata: SchemaMigrationMetadata,
        body: SchemaMigrationBody,
        checksum: [u8; 32],
        recovery: bool,
        context: &SchemaMigrationContext,
        observe_commit: &mut (dyn FnMut(Option<u64>) + Send),
    ) -> DbResult<u64> {
        self.require_durable_schema_migration_store()?;
        let _admin = self.schema_migration_admin_lock().await;
        self.flush_journal_tail().await?;
        let history = self.read_schema_migration_history(identity).await?;
        // The boundary (apply admission) computed this checksum over the
        // operations' pinned dictionaries; the journal persists it verbatim
        // (field-id wire §11: no catalogue/journal checksum rewrite).
        body.validate()
            .map_err(|error| DbError::Validation(error.to_string()))?;
        if body.metadata != metadata {
            return Err(DbError::Validation(
                "migration metadata differs from body metadata".into(),
            ));
        }
        let control = self.load_control(identity).await?;
        let actual_generation = control.as_ref().map_or(0, |control| control.generation);
        if actual_generation != expected_generation {
            return Err(fence_conflict(
                identity,
                expected_generation,
                actual_generation,
            ));
        }
        let fence_owned = control.as_ref().is_some_and(|c| c.state == "owned");
        let already_applied = history
            .applied
            .iter()
            .any(|e| e.migration.id == metadata.id);
        // An owned fence is taken over only by explicit recovery of an unapplied migration.
        if fence_owned && (!recovery || already_applied) {
            return Err(DbError::Validation(format!(
                "schema migration fence for {identity} is already owned"
            )));
        }
        if let Some(applied) = history
            .applied
            .iter()
            .find(|event| event.migration.id == metadata.id)
        {
            if applied.migration.ordinal != metadata.ordinal || applied.checksum != checksum {
                return Err(DbError::Validation(format!(
                    "applied migration '{}' does not match stored ordinal/checksum",
                    metadata.id
                )));
            }
            return Err(DbError::Validation(format!(
                "migration '{}' is already applied",
                metadata.id
            )));
        }
        // A refused run is forgotten: its id may come again with another body.
        let recorded = history
            .events
            .iter()
            .rposition(|event| {
                event.kind == JournalEventKind::Refused && event.migration.id == metadata.id
            })
            .map_or(0, |refused| refused + 1);
        if history.events[recorded..]
            .iter()
            .any(|event| event.migration.id == metadata.id && event.checksum != checksum)
        {
            return Err(DbError::Validation(format!(
                "migration '{}' checksum differs from recorded history",
                metadata.id
            )));
        }
        let expected_ordinal = history
            .applied
            .last()
            .map_or(1, |event| event.migration.ordinal.saturating_add(1));
        if recovery {
            let pending = history.unresolved.last().ok_or_else(|| {
                DbError::Validation(
                    "explicit recovery requires unresolved migration history".into(),
                )
            })?;
            if pending.migration.id != metadata.id
                || pending.checksum != checksum
                || pending.migration.ordinal != metadata.ordinal
            {
                return Err(DbError::Validation(
                    "recovery body must match the unresolved migration id, ordinal, and checksum"
                        .into(),
                ));
            }
        } else if !history.unresolved.is_empty() {
            return Err(DbError::Validation(format!("schema migration history for {identity} is unresolved; explicit recovery is required")));
        } else if metadata.ordinal != expected_ordinal {
            return Err(DbError::Validation(format!(
                "schema migration ordinal gap: expected {expected_ordinal}, received {}",
                metadata.ordinal
            )));
        }
        if let Some(control) = &control {
            if control.sequence
                != history
                    .last_sequence
                    .checked_add(1)
                    .ok_or_else(|| DbError::Internal("schema migration sequence overflow".into()))?
            {
                return Err(DbError::Internal(format!(
                    "schema migration control/event sequence drift for {identity}"
                )));
            }
            validate_control_history(control, &history, &control.row_id)?;
        } else if history.last_sequence != 0 {
            return Err(DbError::Internal(format!(
                "schema migration control record missing for non-empty history {identity}"
            )));
        }
        let generation = expected_generation.checked_add(1).ok_or_else(|| {
            DbError::Internal("schema migration fence generation overflow".into())
        })?;
        let kind = if recovery {
            JournalEventKind::RecoveryAcquired
        } else {
            JournalEventKind::Started
        };
        let sequence = control.as_ref().map_or(1, |control| control.sequence);
        let event = JournalEvent::new(
            JournalEventInput {
                identity,
                sequence,
                migration: metadata.clone(),
                checksum,
                kind,
                body: Some(body),
                operation_index: None,
                evidence: None,
                fence_generation: generation,
            },
            context,
        );
        validate_candidate(&history, event.clone())?;
        let mut fields = control_fields(identity, control.as_ref());
        fields.insert("generation".into(), QueryValue::Str(generation.to_string()));
        fields.insert("sequence".into(), next_sequence(sequence)?);
        fields.insert("owner".into(), QueryValue::Str(metadata.id.clone()));
        fields.insert("state".into(), QueryValue::Str("owned".into()));
        Box::pin(self.commit_transition(
            control.as_ref(),
            QueryValue::Map(fields),
            &event,
            observe_commit,
        ))
        .await?;
        Ok(generation)
    }
    pub async fn append_schema_migration_event(
        &self,
        identity: DatabaseIdentity,
        expected_generation: u64,
        metadata: SchemaMigrationMetadata,
        checksum: [u8; 32],
        step: SchemaMigrationStep,
        context: &SchemaMigrationContext,
    ) -> DbResult<JournalEvent> {
        let SchemaMigrationStep {
            kind,
            operation_index,
            evidence,
        } = step;
        self.require_durable_schema_migration_store()?;
        let _admin = self.schema_migration_admin_lock().await;
        self.flush_journal_tail().await?;
        let history = self.read_schema_migration_history(identity).await?;
        let control = self.load_control(identity).await?.ok_or_else(|| {
            DbError::Validation(format!(
                "schema migration fence for {identity} is not acquired"
            ))
        })?;
        if control.generation != expected_generation
            || control.owner.as_deref() != Some(metadata.id.as_str())
            || control.state != "owned"
        {
            return Err(fence_conflict(
                identity,
                expected_generation,
                control.generation,
            ));
        }
        if control.sequence
            != history
                .last_sequence
                .checked_add(1)
                .ok_or_else(|| DbError::Internal("schema migration sequence overflow".into()))?
        {
            return Err(DbError::Internal(format!(
                "schema migration control/event sequence drift for {identity}"
            )));
        }
        validate_control_history(&control, &history, &control.row_id)?;
        let event = JournalEvent::new(
            JournalEventInput {
                identity,
                sequence: control.sequence,
                migration: metadata.clone(),
                checksum,
                kind,
                body: None,
                operation_index,
                evidence,
                fence_generation: expected_generation,
            },
            context,
        );
        validate_candidate(&history, event.clone())?;
        let mut fields = control_fields(identity, Some(&control));
        fields.insert("sequence".into(), next_sequence(control.sequence)?);
        Box::pin(self.commit_transition(
            Some(&control),
            QueryValue::Map(fields),
            &event,
            &mut |_| {},
        ))
        .await?;
        Ok(event)
    }
    /// End the run of `metadata` at operation `index`, which was refused and
    /// changed nothing: one event records it and releases the fence. Returns
    /// the released generation.
    pub(in crate::shamir_db) async fn refuse_schema_migration_step(
        &self,
        (identity, expected_generation): (DatabaseIdentity, u64),
        metadata: SchemaMigrationMetadata,
        checksum: [u8; 32],
        (index, evidence): (u32, String),
        context: &SchemaMigrationContext,
    ) -> DbResult<u64> {
        self.require_durable_schema_migration_store()?;
        let _admin = self.schema_migration_admin_lock().await;
        self.flush_journal_tail().await?;
        let history = self.read_schema_migration_history(identity).await?;
        let control = self.load_control(identity).await?.ok_or_else(|| {
            DbError::Validation(format!(
                "schema migration fence for {identity} is not acquired"
            ))
        })?;
        if control.generation != expected_generation
            || control.owner.as_deref() != Some(metadata.id.as_str())
            || control.state != "owned"
        {
            return Err(fence_conflict(
                identity,
                expected_generation,
                control.generation,
            ));
        }
        validate_control_history(&control, &history, &control.row_id)?;
        let generation = expected_generation.checked_add(1).ok_or_else(|| {
            DbError::Internal("schema migration fence generation overflow".into())
        })?;
        let event = JournalEvent::new(
            JournalEventInput {
                identity,
                sequence: control.sequence,
                migration: metadata,
                checksum,
                kind: JournalEventKind::Refused,
                body: None,
                operation_index: Some(index),
                evidence: Some(evidence),
                fence_generation: generation,
            },
            context,
        );
        validate_candidate(&history, event.clone())?;
        let mut fields = control_fields(identity, Some(&control));
        fields.insert("generation".into(), QueryValue::Str(generation.to_string()));
        fields.insert("sequence".into(), next_sequence(control.sequence)?);
        fields.insert("owner".into(), QueryValue::Null);
        fields.insert("state".into(), QueryValue::Str("released".into()));
        Box::pin(self.commit_transition(
            Some(&control),
            QueryValue::Map(fields),
            &event,
            &mut |_| {},
        ))
        .await?;
        Ok(generation)
    }
    pub async fn release_schema_migration_fence(
        &self,
        identity: DatabaseIdentity,
        expected_generation: u64,
        metadata: SchemaMigrationMetadata,
        checksum: [u8; 32],
        context: &SchemaMigrationContext,
    ) -> DbResult<u64> {
        self.require_durable_schema_migration_store()?;
        let _admin = self.schema_migration_admin_lock().await;
        self.flush_journal_tail().await?;
        let history = self.read_schema_migration_history(identity).await?;
        let control = self.load_control(identity).await?.ok_or_else(|| {
            DbError::Validation(format!(
                "schema migration fence for {identity} is not acquired"
            ))
        })?;
        if control.generation != expected_generation
            || control.owner.as_deref() != Some(metadata.id.as_str())
            || control.state != "owned"
        {
            return Err(fence_conflict(
                identity,
                expected_generation,
                control.generation,
            ));
        }
        let applied_for_release = history.events.iter().any(|event| {
            event.migration == metadata
                && event.checksum == checksum
                && event.kind == JournalEventKind::Applied
                && event.fence_generation == expected_generation
        });
        if !applied_for_release {
            return Err(DbError::Validation(format!(
                "migration '{}' cannot release its fence before durable applied completion",
                metadata.id
            )));
        }
        if control.sequence
            != history
                .last_sequence
                .checked_add(1)
                .ok_or_else(|| DbError::Internal("schema migration sequence overflow".into()))?
        {
            return Err(DbError::Internal(format!(
                "schema migration control/event sequence drift for {identity}"
            )));
        }
        validate_control_history(&control, &history, &control.row_id)?;
        let generation = expected_generation.checked_add(1).ok_or_else(|| {
            DbError::Internal("schema migration fence generation overflow".into())
        })?;
        let event = JournalEvent::new(
            JournalEventInput {
                identity,
                sequence: control.sequence,
                migration: metadata.clone(),
                checksum,
                kind: JournalEventKind::FenceReleased,
                body: None,
                operation_index: None,
                evidence: None,
                fence_generation: generation,
            },
            context,
        );
        validate_candidate(&history, event.clone())?;
        let mut fields = control_fields(identity, Some(&control));
        fields.insert("generation".into(), QueryValue::Str(generation.to_string()));
        fields.insert("sequence".into(), next_sequence(control.sequence)?);
        fields.insert("owner".into(), QueryValue::Null);
        fields.insert("state".into(), QueryValue::Str("released".into()));
        Box::pin(self.commit_transition(
            Some(&control),
            QueryValue::Map(fields),
            &event,
            &mut |_| {},
        ))
        .await?;
        Ok(generation)
    }
    /// Open-time fence snapshot after full journal and control validation.
    /// A terminal `Applied` proves effects, but only `FenceReleased` frees
    /// the fence; `Refused` frees it itself. Do not add `Applied` to the
    /// operation-recovery queue.
    pub async fn owned_schema_migration_fence(
        &self,
        identity: DatabaseIdentity,
    ) -> DbResult<Option<u64>> {
        let history = self.read_schema_migration_history(identity).await?;
        Ok(history
            .events
            .last()
            .filter(|event| {
                !matches!(
                    event.kind,
                    JournalEventKind::FenceReleased | JournalEventKind::Refused
                )
            })
            .map(|event| event.fence_generation))
    }
    /// The journal partition's explicit durable tail; also the retry's pre-ack tail (finding 1).
    async fn flush_journal_tail(&self) -> DbResult<()> {
        self.sync_schema_migration_journal_tail().await
    }

    async fn load_control(&self, identity: DatabaseIdentity) -> DbResult<Option<ControlRecord>> {
        let table = self.table(TABLE_SCHEMA_MIGRATION_EVENTS).await?;
        let records = read_journal_partition_records(&table).await?;
        let mut found = None;
        for (row_id, value) in records {
            if value.get("record_type").and_then(QueryValue::as_str) == Some("control")
                && value.get("record_key").and_then(QueryValue::as_str)
                    == Some(control_key(identity).as_str())
                && value.get("database_identity").and_then(QueryValue::as_str)
                    == Some(identity.to_string().as_str())
                && found.replace((row_id.clone(), value)).is_some()
            {
                return Err(corrupt(&row_id, "duplicate control record"));
            }
        }
        let Some((row_id, raw_value)) = found else {
            return Ok(None);
        };
        let refs = new_map();
        let context = table.info_store_read_view().filter_context(&refs).await?;
        let mut query = ReadQuery::new(TABLE_SCHEMA_MIGRATION_EVENTS).filter(Filter::And {
            filters: vec![
                Filter::Eq {
                    field: SystemStore::field_target(&table, "record_key").await?,
                    value: FilterValue::String(control_key(identity)),
                },
                Filter::Eq {
                    field: SystemStore::field_target(&table, "database_identity").await?,
                    value: FilterValue::String(identity.to_string()),
                },
            ],
        });
        query.with_version = true;
        let result = table.read(&query, &context).await?;
        if !result.corrupt_records.is_empty() {
            return Err(corrupt(
                &row_id,
                "control record query could not decode the row",
            ));
        }
        let Some(record) = result.records.first() else {
            return Err(corrupt(
                &row_id,
                "control record disappeared during version read",
            ));
        };
        if record.as_value().as_ref() != &raw_value {
            return Err(corrupt(
                &row_id,
                "control record changed during version read",
            ));
        }
        let versions = result
            .versions
            .as_ref()
            .ok_or_else(|| corrupt(&row_id, "control record read returned no MVCC version"))?;
        let version = match versions.as_slice() {
            [version] if result.records.len() == 1 => *version,
            _ => {
                return Err(corrupt(
                    &row_id,
                    "control record read returned invalid MVCC versions",
                ))
            }
        };
        let control = decode_control(&raw_value, &row_id, identity, version)?;
        Ok(Some(control))
    }
    async fn commit_transition(
        &self,
        prior: Option<&ControlRecord>,
        control_row: QueryValue,
        event: &JournalEvent,
        observe_commit: &mut (dyn FnMut(Option<u64>) + Send),
    ) -> DbResult<()> {
        self.catalogue_write_fault_gate()?;
        let table = self.table(TABLE_SCHEMA_MIGRATION_EVENTS).await?;
        let event_row = event_row(event)?;
        let mut records = Vec::new();
        if prior.is_none() {
            records.push(record_idmsgpack(self, &table, &control_row).await?);
        }
        records.push(record_idmsgpack(self, &table, &event_row).await?);
        let inserts = InsertOp {
            insert_into: TableRef::new(TABLE_SCHEMA_MIGRATION_EVENTS),
            records_idmsgpack: records,
            select: None,
            on_conflict: None,
        };
        let expected = if prior.is_none() { 2 } else { 1 };
        // First journal commit (`prior.is_none()`): the journal table has no
        // rows yet, so the CAS-update filter targets are not even resolved —
        // resolving them on a never-written table would read an un-interned
        // spelling as an internal error instead of "nothing to update".
        let update = match prior {
            Some(prior) => {
                let record_key_target = SystemStore::field_target(&table, "record_key").await?;
                let database_identity_target =
                    SystemStore::field_target(&table, "database_identity").await?;
                let generation_target = SystemStore::field_target(&table, "generation").await?;
                Some(UpdateOp {
                    update: TableRef::new(TABLE_SCHEMA_MIGRATION_EVENTS),
                    where_clause: Some(Filter::And {
                        filters: vec![
                            Filter::Eq {
                                field: record_key_target,
                                value: FilterValue::String(control_key(event.database_identity)),
                            },
                            Filter::Eq {
                                field: database_identity_target,
                                value: FilterValue::String(event.database_identity.to_string()),
                            },
                            Filter::Eq {
                                field: generation_target,
                                value: FilterValue::String(prior.generation.to_string()),
                            },
                        ],
                    }),
                    set: dval_from_qv(self, &table, &control_row).await?,
                    select: None,
                    expected_version: Some(prior.version),
                })
            }
            None => None,
        };
        let repo = self.system_repo()?;
        let alias = "schema_migration_transition";
        let (mut tx, snapshot) = Box::pin(repo.begin_implicit_batch_tx(Actor::System, alias))
            .await
            .map_err(|error| DbError::Internal(error.to_string()))?;
        Box::pin(async {
            if let Some(update) = update {
                let refs = new_map();
                let context = table.info_store_read_view().filter_context(&refs).await?;
                let updated = table
                    .execute_update_tx(&update, &context, &mut tx, None, &Actor::System, 0)
                    .await?;
                if updated.affected != 1 {
                    return Err(DbError::Validation(
                        "schema migration control CAS did not affect exactly one row".into(),
                    ));
                }
            }
            let inserted = table
                .execute_insert_tx(&inserts, &mut tx, false, None, &Actor::System, 0)
                .await?;
            if inserted.affected != expected {
                return Err(DbError::Validation(if expected == 1 {
                    "schema migration event insert did not affect exactly one row".into()
                } else {
                    "initial schema migration control/event insert must affect exactly two rows"
                        .into()
                }));
            }
            Ok::<(), DbError>(())
        })
        .await
        .map_err(|error| {
            let batch = BatchError::QueryError {
                alias: alias.into(),
                message: error.to_string(),
                code: error.code().map(str::to_owned),
            };
            DbError::Internal(batch.to_string())
        })?;
        // The engine driver can detach when the awaiting request is dropped.
        observe_commit(Some(event.fence_generation));
        let result = Box::pin(repo.commit_implicit_batch_tx(tx, alias)).await;
        drop(snapshot);
        result.map_err(|error| {
            // Synchronous implicit commit reports publication as Ok (including
            // WAL durability warnings), and ambiguous WAL errors as requires-reopen.
            if error.code() != Some("wal_requires_reopen") {
                observe_commit(None);
            }
            DbError::Internal(error.to_string())
        })?;
        self.persist_table_interner(&table, Some(&event_row))
            .await?;
        self.flush_system_repo_durable(&table).await
    }
}

fn validate_candidate(history: &MigrationHistory, event: JournalEvent) -> DbResult<()> {
    let mut rows = history
        .events
        .iter()
        .map(|existing| (existing.clone(), existing.event_id.clone()))
        .collect::<Vec<_>>();
    rows.push((event.clone(), event.event_id.clone()));
    validate_history(event.database_identity, rows).map(|_| ())
}

async fn read_journal_partition_records(
    table: &crate::engine::table::TableManager,
) -> DbResult<Vec<(String, QueryValue)>> {
    let interner = table.info_store_read_view().interner_read_view().await?;
    let mut records = Vec::new();
    // STRICT scan (fail-closed): `list_stream` silently SKIPS a malformed
    // physical key; the codec mapping below turns it into the typed refusal.
    let mut stream = Box::pin(table.list_stream_strict(256));
    while let Some(batch) = stream.next().await {
        // A raw codec failure is physical corruption — typed whole-open,
        // redacted; infra failures pass through unmasked.
        let batch = batch.map_err(|error| match error {
            DbError::Codec(_) => DbError::SchemaMigrationJournalUnreadable(
                "the schema migration journal scan hit undecodable raw bytes".into(),
            ),
            other => other,
        })?;
        for (id, record) in batch {
            let row_id = id.to_string();
            row_id
                .parse::<RecordId>()
                .map_err(|_| unattributable(&row_id, "invalid physical record id".into()))?;
            let materialize_failed = || unattributable(&row_id, "record bytes undecodable".into());
            let value = match record {
                crate::engine::table::record_cow::RecordCow::Borrowed(bytes) => interner
                    .record_bytes_to_query_value(&bytes)
                    .map_err(|_| materialize_failed())?
                    .ok_or_else(|| {
                        unattributable(&row_id, "record bytes are not a supported value".into())
                    })?,
                crate::engine::table::record_cow::RecordCow::Owned(value) => interner
                    .inner_to_query_value(&value)
                    .map_err(|_| materialize_failed())?,
            };
            records.push((row_id, value));
        }
    }
    Ok(records)
}

fn next_sequence(sequence: u64) -> DbResult<QueryValue> {
    sequence
        .checked_add(1)
        .map(|next| QueryValue::Str(next.to_string()))
        .ok_or_else(|| DbError::Internal("schema migration event sequence overflow".into()))
}

pub(super) fn control_key(identity: DatabaseIdentity) -> String {
    format!("control/{identity}")
}

fn control_fields(
    identity: DatabaseIdentity,
    control: Option<&ControlRecord>,
) -> shamir_types::types::common::TMap<String, QueryValue> {
    let mut fields = new_map();
    fields.insert(
        "record_version".into(),
        QueryValue::Str(JOURNAL_RECORD_VERSION.to_string()),
    );
    fields.insert("record_type".into(), QueryValue::Str("control".into()));
    fields.insert("record_key".into(), QueryValue::Str(control_key(identity)));
    fields.insert(
        "database_identity".into(),
        QueryValue::Str(identity.to_string()),
    );
    let generation = control.map_or(0, |value| value.generation);
    let sequence = control.map_or(1, |value| value.sequence);
    fields.insert("generation".into(), QueryValue::Str(generation.to_string()));
    fields.insert("sequence".into(), QueryValue::Str(sequence.to_string()));
    let owner = control.and_then(|value| value.owner.clone());
    fields.insert(
        "owner".into(),
        owner.map_or(QueryValue::Null, QueryValue::Str),
    );
    let state = control.map_or("idle", |value| value.state.as_str());
    fields.insert("state".into(), QueryValue::Str(state.to_owned()));
    fields
}

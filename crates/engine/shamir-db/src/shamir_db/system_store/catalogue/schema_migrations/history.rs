use std::collections::{BTreeMap, BTreeSet};

use shamir_query_types::admin::types::schema_migration::{
    canonical_body_checksum_before_field_ids, canonical_body_checksum_with, SchemaMigrationBody,
    SchemaMigrationMetadata,
};

use super::event::{JournalEvent, JournalEventKind};
use super::step::split_carried;
use super::DatabaseIdentity;
use crate::{DbError, DbResult};

#[derive(Clone, Debug, PartialEq)]
pub struct MigrationHistory {
    pub events: Vec<JournalEvent>,
    pub applied: Vec<JournalEvent>,
    pub unresolved: Vec<JournalEvent>,
    pub last_sequence: u64,
    pub current_status: Option<JournalEventKind>,
    pub in_doubt: bool,
    /// The last refused run, until a later run of its ordinal is applied.
    pub refused: Option<RefusedRun>,
}

impl MigrationHistory {
    /// The events of the latest run, from its `Started` on.
    pub fn current_run(&self) -> &[JournalEvent] {
        let started = self
            .events
            .iter()
            .rposition(|event| event.kind == JournalEventKind::Started);
        &self.events[started.unwrap_or(0)..]
    }
}

/// What refused runs did: the last one's operations, or an earlier one's where
/// the last stopped short of them.
#[derive(Clone, Debug, PartialEq)]
pub struct RefusedRun {
    pub ordinal: u64,
    pub body: SchemaMigrationBody,
    /// The body's ids are stand-ins: it came from a named row.
    pub named: bool,
    /// The pre-state each completed operation recorded, in order.
    pub completed: Vec<Option<String>>,
}

struct ActiveMigration {
    metadata: SchemaMigrationMetadata,
    checksum: [u8; 32],
    body: SchemaMigrationBody,
    /// `body` came from a named row: its ids are stand-ins.
    named: bool,
    generation: u64,
    completed: usize,
    pending: Option<u32>,
    /// The intent evidence of each operation so far.
    intents: Vec<Option<String>>,
    status: JournalEventKind,
    status_event: JournalEvent,
}

pub(super) fn validate_history(
    identity: DatabaseIdentity,
    mut rows: Vec<(JournalEvent, String)>,
) -> DbResult<MigrationHistory> {
    rows.sort_by_key(|(event, _)| event.sequence);
    adopt_current_checksums(&mut rows);
    let mut event_ids = BTreeSet::new();
    let mut migrations = BTreeMap::<String, (u64, [u8; 32], SchemaMigrationMetadata)>::new();
    let mut ordinals = BTreeMap::<u64, String>::new();
    let mut applied = Vec::new();
    let mut active: Option<ActiveMigration> = None;
    let mut refused: Option<RefusedRun> = None;
    let mut last_sequence = 0_u64;
    let mut last_generation = 0_u64;

    for (event, row_id) in &rows {
        event.validate_envelope(row_id)?;
        if event.database_identity != identity {
            return Err(corrupt(row_id, "database identity partition mismatch"));
        }
        let expected_sequence = last_sequence
            .checked_add(1)
            .ok_or_else(|| corrupt(row_id, "event sequence overflow"))?;
        if event.sequence != expected_sequence {
            return Err(corrupt(row_id, "event sequence gap or duplicate"));
        }
        last_sequence = event.sequence;
        if !event_ids.insert(event.event_id.as_str()) {
            return Err(corrupt(row_id, "duplicate event id"));
        }
        let is_new_migration = !migrations.contains_key(event.migration.id.as_str());
        match migrations.get(event.migration.id.as_str()) {
            Some((ordinal, checksum, metadata))
                if *ordinal != event.migration.ordinal
                    || checksum != &event.checksum
                    || metadata != &event.migration =>
            {
                return Err(corrupt(row_id, "migration metadata/checksum drift"));
            }
            Some(_) => {}
            None => {
                if event.kind != JournalEventKind::Started {
                    return Err(corrupt(
                        row_id,
                        "migration does not begin with started event",
                    ));
                }
                if let std::collections::btree_map::Entry::Vacant(e) =
                    ordinals.entry(event.migration.ordinal)
                {
                    e.insert(event.migration.id.clone());
                } else {
                    return Err(corrupt(row_id, "duplicate migration ordinal"));
                }
                let expected_ordinal = applied.len() as u64 + 1;
                if event.migration.ordinal != expected_ordinal {
                    return Err(corrupt(row_id, "migration ordinal gap or reorder"));
                }
                migrations.insert(
                    event.migration.id.clone(),
                    (
                        event.migration.ordinal,
                        event.checksum,
                        event.migration.clone(),
                    ),
                );
            }
        }

        match event.kind {
            JournalEventKind::Started => {
                if !is_new_migration
                    || active.is_some()
                    || event.fence_generation <= last_generation
                {
                    return Err(corrupt(
                        row_id,
                        "started event overlaps migration or regresses fence",
                    ));
                }
                let body = event
                    .body
                    .clone()
                    .ok_or_else(|| corrupt(row_id, "started event has no body"))?;
                active = Some(ActiveMigration {
                    metadata: event.migration.clone(),
                    checksum: event.checksum,
                    body,
                    named: event.named_fields.is_some(),
                    generation: event.fence_generation,
                    completed: 0,
                    pending: None,
                    intents: Vec::new(),
                    status: event.kind,
                    status_event: event.clone(),
                });
                last_generation = event.fence_generation;
            }
            JournalEventKind::RecoveryAcquired => {
                let state = active
                    .as_mut()
                    .ok_or_else(|| corrupt(row_id, "recovery has no unresolved migration"))?;
                if !matches!(
                    state.status,
                    JournalEventKind::Started
                        | JournalEventKind::OperationIntent
                        | JournalEventKind::OperationComplete
                        | JournalEventKind::InDoubt
                        | JournalEventKind::Failed
                        | JournalEventKind::RecoveryAcquired
                ) || state.metadata != event.migration
                    || state.checksum != event.checksum
                    || event.fence_generation <= last_generation
                    // Stand-in ids cannot match real ones; the checksum
                    // above already ties the two bodies.
                    || (!state.named
                        && event.named_fields.is_none()
                        && event.body.as_ref() != Some(&state.body))
                {
                    return Err(corrupt(
                        row_id,
                        "recovery must match unresolved migration and acquire a newer fence",
                    ));
                }
                state.generation = event.fence_generation;
                state.status = event.kind;
                state.status_event = event.clone();
                last_generation = event.fence_generation;
            }
            JournalEventKind::OperationIntent => {
                let state = active
                    .as_mut()
                    .ok_or_else(|| corrupt(row_id, "operation intent has no active migration"))?;
                let expected_index = u32::try_from(state.completed)
                    .map_err(|_| corrupt(row_id, "operation index overflow"))?;
                if !matches!(
                    state.status,
                    JournalEventKind::Started
                        | JournalEventKind::RecoveryAcquired
                        | JournalEventKind::OperationComplete
                ) || state.pending.is_some()
                    || state.metadata != event.migration
                    || state.checksum != event.checksum
                    || state.completed >= state.body.operations.len()
                    || event.operation_index != Some(expected_index)
                    || event.fence_generation != state.generation
                // Intent evidence is optional pre-state recording (R1c 2b-3b
                // resume reconcile); None stays valid for legacy journals.
                {
                    return Err(corrupt(
                        row_id,
                        "operation intent is not the next operation under the active fence",
                    ));
                }
                state.pending = Some(expected_index);
                let (_, pre_state) = split_carried(event.evidence.as_deref());
                state.intents.push(pre_state.map(str::to_owned));
                state.status = event.kind;
                state.status_event = event.clone();
            }
            JournalEventKind::OperationComplete => {
                let state = active.as_mut().ok_or_else(|| {
                    corrupt(row_id, "operation completion has no active migration")
                })?;
                if !matches!(
                    state.status,
                    JournalEventKind::OperationIntent | JournalEventKind::RecoveryAcquired
                ) || state.pending.is_none()
                    || state.pending != event.operation_index
                    || state.metadata != event.migration
                    || state.checksum != event.checksum
                    || event.fence_generation != state.generation
                    || event.evidence.as_deref().is_none_or(str::is_empty)
                {
                    return Err(corrupt(
                        row_id,
                        "operation completion has no matching pending intent/evidence",
                    ));
                }
                state.pending = None;
                state.completed = state
                    .completed
                    .checked_add(1)
                    .ok_or_else(|| corrupt(row_id, "operation count overflow"))?;
                state.status = event.kind;
                state.status_event = event.clone();
            }
            JournalEventKind::Applied => {
                let state = active
                    .as_mut()
                    .ok_or_else(|| corrupt(row_id, "applied event has no active migration"))?;
                if !matches!(
                    state.status,
                    JournalEventKind::Started
                        | JournalEventKind::RecoveryAcquired
                        | JournalEventKind::OperationComplete
                ) || state.pending.is_some()
                    || state.metadata != event.migration
                    || state.checksum != event.checksum
                    || state.completed != state.body.operations.len()
                    || event.fence_generation != state.generation
                    || event.evidence.as_deref().is_none_or(str::is_empty)
                {
                    return Err(corrupt(
                        row_id,
                        "applied event precedes complete operations/final evidence",
                    ));
                }
                applied.push(event.clone());
                refused = None;
                state.status = event.kind;
                state.status_event = event.clone();
            }
            JournalEventKind::InDoubt | JournalEventKind::Failed => {
                let state = active
                    .as_mut()
                    .ok_or_else(|| corrupt(row_id, "failure event has no active migration"))?;
                if !matches!(
                    state.status,
                    JournalEventKind::Started
                        | JournalEventKind::RecoveryAcquired
                        | JournalEventKind::OperationIntent
                        | JournalEventKind::OperationComplete
                ) || state.metadata != event.migration
                    || state.checksum != event.checksum
                    || event.fence_generation != state.generation
                    || event.evidence.as_deref().is_none_or(str::is_empty)
                {
                    return Err(corrupt(
                        row_id,
                        "failure event follows terminal state or has stale fence",
                    ));
                }
                state.status = event.kind;
                state.status_event = event.clone();
            }
            JournalEventKind::Refused => {
                let mut state = active
                    .take()
                    .ok_or_else(|| corrupt(row_id, "refusal has no active migration"))?;
                let next = u32::try_from(state.completed)
                    .map_err(|_| corrupt(row_id, "operation index overflow"))?;
                if !matches!(
                    state.status,
                    JournalEventKind::Started
                        | JournalEventKind::RecoveryAcquired
                        | JournalEventKind::OperationIntent
                        | JournalEventKind::OperationComplete
                ) || state.metadata != event.migration
                    || state.checksum != event.checksum
                    || state.completed >= state.body.operations.len()
                    || event.operation_index != Some(next)
                    || event.fence_generation <= state.generation
                {
                    return Err(corrupt(
                        row_id,
                        "refusal does not name the next operation under a newer generation",
                    ));
                }
                // Nothing was applied: its id and ordinal are free again.
                migrations.remove(event.migration.id.as_str());
                ordinals.remove(&event.migration.ordinal);
                state.intents.truncate(state.completed);
                // A run that stopped short of what an earlier refused one did
                // keeps that list: the operations after its stop may still be
                // in effect. Admission checks each before carrying it.
                let done = state.intents.len();
                let short = refused.as_ref().is_some_and(|earlier| {
                    earlier.ordinal == state.metadata.ordinal
                        && earlier.completed.len() > done
                        && earlier.body.operations.get(..done) == state.body.operations.get(..done)
                });
                if !short {
                    refused = Some(RefusedRun {
                        ordinal: state.metadata.ordinal,
                        body: state.body,
                        named: state.named,
                        completed: state.intents,
                    });
                }
                last_generation = event.fence_generation;
            }
            JournalEventKind::FenceReleased => {
                let state = active
                    .take()
                    .ok_or_else(|| corrupt(row_id, "fence release has no active migration"))?;
                if state.status != JournalEventKind::Applied
                    || state.metadata != event.migration
                    || state.checksum != event.checksum
                    || state.pending.is_some()
                    || event.fence_generation <= state.generation
                {
                    return Err(corrupt(
                        row_id,
                        "fence release requires applied migration and newer generation",
                    ));
                }
                last_generation = event.fence_generation;
            }
        }
    }

    let current_status = active
        .as_ref()
        .map(|state| state.status)
        .or_else(|| applied.last().map(|_| JournalEventKind::Applied));
    let in_doubt = active.as_ref().is_some_and(|state| {
        matches!(
            state.status,
            JournalEventKind::Started
                | JournalEventKind::OperationIntent
                | JournalEventKind::OperationComplete
                | JournalEventKind::InDoubt
                | JournalEventKind::Failed
                | JournalEventKind::RecoveryAcquired
        )
    });
    let unresolved = if in_doubt {
        active
            .as_ref()
            .map(|state| vec![state.status_event.clone()])
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(MigrationHistory {
        events: rows.into_iter().map(|(event, _)| event).collect(),
        applied,
        unresolved,
        last_sequence,
        current_status,
        in_doubt,
        refused,
    })
}

/// A migration journaled before field ids keeps the checksum of the older
/// encoding in its rows. Where that checksum verifies against the stored body,
/// the history speaks the current form, so the unchanged migration is
/// recognised. A body without a current form keeps the stored checksum.
fn adopt_current_checksums(rows: &mut [(JournalEvent, String)]) {
    let adopted: Vec<(String, [u8; 32], [u8; 32])> = rows
        .iter()
        .filter(|(event, _)| event.kind == JournalEventKind::Started)
        .filter_map(|(event, _)| {
            let (body, names) = (event.body.as_ref()?, event.named_fields.as_ref()?);
            if canonical_body_checksum_before_field_ids(body, names) != Ok(event.checksum) {
                return None;
            }
            let current = canonical_body_checksum_with(body, names).ok()?;
            Some((event.migration.id.clone(), event.checksum, current))
        })
        .collect();
    for (event, _) in rows {
        let found = adopted
            .iter()
            .find(|(id, stored, _)| *id == event.migration.id && *stored == event.checksum);
        if let Some((_, _, current)) = found {
            event.checksum = *current;
        }
    }
}

fn corrupt(row_id: &str, cause: &str) -> DbError {
    DbError::SchemaMigrationJournalUnreadable(format!(
        "corrupt schema migration journal record {row_id}: {cause}"
    ))
}

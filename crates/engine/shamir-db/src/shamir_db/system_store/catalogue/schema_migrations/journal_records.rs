//! Control-record decode and history validation for the schema migration
//! journal. Split from `journal.rs` for the 1000-line layout limit.

use shamir_types::types::value::QueryValue;

use super::event::{JournalEventKind, JOURNAL_RECORD_VERSION};
use super::history::MigrationHistory;
use super::identity::DatabaseIdentity;
use super::journal::{control_key, ControlRecord};
use crate::{DbError, DbResult};

pub(super) fn decode_control(
    row: &QueryValue,
    row_id: &str,
    identity: DatabaseIdentity,
    version: u64,
) -> DbResult<ControlRecord> {
    let record_version = row
        .get("record_version")
        .and_then(QueryValue::as_str)
        .ok_or_else(|| corrupt(row_id, "missing or non-string record_version"))?
        .parse::<u16>()
        .map_err(|error| corrupt(row_id, &format!("invalid record_version: {error}")))?;
    if record_version != JOURNAL_RECORD_VERSION {
        return Err(corrupt(
            row_id,
            &format!("unknown mandatory record version {record_version}"),
        ));
    }
    let stored_identity = row
        .get("database_identity")
        .and_then(QueryValue::as_str)
        .ok_or_else(|| corrupt(row_id, "missing or non-string database_identity"))?
        .parse::<DatabaseIdentity>()
        .map_err(|error| corrupt(row_id, &format!("invalid database_identity: {error}")))?;
    let record_key = row.get("record_key").and_then(QueryValue::as_str);
    if row.get("record_type").and_then(QueryValue::as_str) != Some("control")
        || stored_identity != identity
        || record_key != Some(control_key(identity).as_str())
    {
        return Err(corrupt(row_id, "control record envelope mismatch"));
    }
    let generation = parse_counter(
        row.get("generation").and_then(QueryValue::as_str),
        row_id,
        "generation",
    )?;
    let sequence = parse_counter(
        row.get("sequence").and_then(QueryValue::as_str),
        row_id,
        "sequence",
    )?;
    if generation == 0 || sequence == 0 {
        return Err(corrupt(
            row_id,
            "control generation and sequence must be positive",
        ));
    }
    let owner = match row.get("owner") {
        Some(QueryValue::Str(owner)) if !owner.is_empty() => Some(owner.clone()),
        Some(QueryValue::Null) => None,
        _ => {
            return Err(corrupt(
                row_id,
                "control owner must be a nonempty string or null",
            ))
        }
    };
    let state = row
        .get("state")
        .and_then(QueryValue::as_str)
        .ok_or_else(|| corrupt(row_id, "missing or non-string state"))?
        .to_owned();
    match (state.as_str(), owner.as_ref()) {
        ("owned", Some(_)) | ("released", None) => {}
        _ => {
            return Err(corrupt(
                row_id,
                "control state/owner combination is invalid",
            ))
        }
    }
    Ok(ControlRecord {
        row_id: row_id.to_owned(),
        generation,
        sequence,
        owner,
        state,
        version,
    })
}

pub(super) fn validate_control_history(
    control: &ControlRecord,
    history: &MigrationHistory,
    row_id: &str,
) -> DbResult<()> {
    let expected_sequence = history
        .last_sequence
        .checked_add(1)
        .ok_or_else(|| corrupt(row_id, "event sequence overflow"))?;
    if control.sequence != expected_sequence {
        return Err(corrupt(
            row_id,
            "control sequence does not follow journal tail",
        ));
    }
    let latest = history.events.last();
    if latest.is_some_and(|event| event.fence_generation != control.generation) {
        return Err(corrupt(
            row_id,
            "control generation differs from latest event",
        ));
    }
    match (
        control.state.as_str(),
        control.owner.as_deref(),
        history.unresolved.last(),
    ) {
        ("owned", Some(owner), Some(event)) if owner == event.migration.id => {}
        ("owned", Some(owner), None)
            if latest.is_some_and(|event| {
                event.kind == JournalEventKind::Applied && owner == event.migration.id
            }) => {}
        ("released", None, None)
            if latest.is_some_and(|event| {
                matches!(
                    event.kind,
                    JournalEventKind::FenceReleased | JournalEventKind::Refused
                )
            }) => {}
        _ => {
            return Err(corrupt(
                row_id,
                "control state/owner does not match journal state",
            ))
        }
    }
    Ok(())
}

fn parse_counter(value: Option<&str>, row_id: &str, field: &str) -> DbResult<u64> {
    value
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| corrupt(row_id, &format!("invalid {field}")))
}

pub(super) fn corrupt(row_id: &str, cause: &str) -> DbError {
    DbError::SchemaMigrationJournalUnreadable(format!(
        "corrupt schema migration journal record {row_id}: {cause}"
    ))
}

pub(super) fn fence_conflict(identity: DatabaseIdentity, expected: u64, actual: u64) -> DbError {
    DbError::Validation(format!("schema migration fence CAS conflict for {identity}: expected generation {expected}, actual {actual}"))
}

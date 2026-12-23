//! Which journal operations of a dropped or renamed table a restore skips.

use bytes::Bytes;
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalOpV2};

use crate::db_instance::replay_to::{DroppedTable, ReplayScope, ReplayScopeError};
use crate::table::{table_token_for, TableConfig};

const OLD: RecordId = RecordId([1; 16]);
const NEW: RecordId = RecordId([2; 16]);

fn put(table: &str, version: u64, incarnation: Option<RecordId>) -> WalEntryV2 {
    let table_id_interned = table_token_for(table);
    let mut ops = Vec::new();
    if let Some(incarnation) = incarnation {
        ops.push(WalOpV2::TableIncarnation {
            table_id_interned,
            incarnation,
        });
    }
    ops.push(WalOpV2::Put {
        table_id_interned,
        rid: RecordId([7; 16]),
        body: Bytes::from_static(b"body"),
    });
    WalEntryV2::new(version, 0, ops).with_commit_version(version)
}

fn scope(present: &str, store_id: RecordId, gone: Option<(&str, u64)>) -> ReplayScope {
    let dropped = gone
        .map(|(name, upto)| DroppedTable {
            name: name.to_string(),
            store_id: Some(OLD),
            upto,
        })
        .into_iter()
        .collect();
    ReplayScope::new(vec![TableConfig::new(present).with_store_id(store_id)]).with_dropped(dropped)
}

/// Versions of the entries that still have operations to replay.
fn replayed(
    scope: &ReplayScope,
    mut entries: Vec<WalEntryV2>,
) -> Result<Vec<u64>, ReplayScopeError> {
    scope.discard_dropped(&mut entries);
    scope.validate(&entries)?;
    Ok(entries
        .iter()
        .filter(|entry| !entry.ops.is_empty())
        .map(|entry| entry.commit_version)
        .collect())
}

#[test]
fn a_recorded_incarnation_is_skipped_at_any_version() {
    let scope = scope("b", NEW, Some(("a", 5)));
    let kept = replayed(&scope, vec![put("a", 9, Some(OLD))]).unwrap();
    assert!(kept.is_empty(), "{kept:?}");
}

#[test]
fn the_present_incarnation_is_kept_below_the_bound() {
    let scope = scope("a", NEW, Some(("a", 9)));
    let kept = replayed(&scope, vec![put("a", 3, Some(NEW))]).unwrap();
    assert_eq!(kept, [3]);
}

#[test]
fn entries_without_an_incarnation_follow_the_version_bound() {
    let scope = scope("a", NEW, Some(("a", 5)));
    let kept = replayed(&scope, vec![put("a", 4, None), put("a", 6, None)]).unwrap();
    assert_eq!(kept, [6]);
}

#[test]
fn a_record_of_a_table_still_held_says_nothing() {
    let scope = scope("a", OLD, Some(("a", 9)));
    let entries = vec![put("a", 3, None), put("a", 4, Some(OLD))];
    assert_eq!(replayed(&scope, entries).unwrap(), [3, 4]);
}

#[test]
fn an_unrecorded_table_still_refuses() {
    let scope = scope("b", NEW, None);
    assert!(matches!(
        replayed(&scope, vec![put("a", 1, Some(OLD))]),
        Err(ReplayScopeError::MissingTableRoute { .. })
    ));
}

#[test]
fn a_record_is_about_the_entries_of_its_table_only() {
    let record = DroppedTable {
        name: "a".to_string(),
        store_id: Some(OLD),
        upto: 5,
    };
    assert!(record.is_journaled_in(&put("a", 9, Some(OLD))));
    assert!(record.is_journaled_in(&put("a", 5, None)));
    assert!(!record.is_journaled_in(&put("a", 6, None)));
    assert!(!record.is_journaled_in(&put("a", 3, Some(NEW))));
    assert!(!record.is_journaled_in(&put("b", 1, Some(OLD))));
}

//! Batches and transactions larger than one receipt used to hold: a batch is
//! cut by bytes, and one transaction is applied whole however large it is.

use std::path::Path;

use shamir_storage::types::RecordKey;
use shamir_tx::{encode_version_key, ChangeOp, ChangelogEvent, RecordChange};
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::meta::repl::bookmark_v3::load_bookmark_v3;
use crate::meta::repl::{MAX_RECEIPT_EVENTS, TARGET_RECEIPT_BYTES};
use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::TableConfig;
use crate::tx::apply_replicated::{apply_replicated_batch, ApplyOutcome, ApplyPolicy};
use crate::tx::ReplicatedEvent;

const MIB: usize = 1024 * 1024;

/// One transaction that puts `rows` records of `value_len` text bytes each.
fn event(leader_version: u64, rows: usize, value_len: usize) -> ReplicatedEvent {
    let value = InnerValue::Str("v".repeat(value_len)).to_bytes().unwrap();
    let changes = (0..rows)
        .map(|row| RecordChange {
            table: "items".into(),
            key: key(leader_version, row).to_bytes(),
            op: ChangeOp::Put,
            value: Some(value.clone()),
        })
        .collect();
    ReplicatedEvent {
        event: ChangelogEvent {
            repo: "leader".into(),
            commit_version: leader_version,
            tx_id: leader_version,
            actor: Actor::System,
            timestamp_ns: 0,
            changes,
            table_incarnations: Vec::new(),
        },
        field_bindings: Vec::new(),
    }
}

fn key(leader_version: u64, row: usize) -> RecordId {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&leader_version.to_be_bytes());
    bytes[8..].copy_from_slice(&(row as u64).to_be_bytes());
    RecordId(bytes)
}

async fn open(path: &Path) -> RepoInstance {
    RepoInstance::from_factory(
        format!(
            "receipt-size-{}",
            path.display().to_string().replace('\\', "_")
        ),
        BoxRepoFactory::fjall_raw(path),
        vec![TableConfig::new("items")],
    )
    .await
    .unwrap()
}

/// Applies `events` as one batch and checks that every row is there, the
/// bookmark stands at the last event and no receipt is left behind.
async fn applies_whole(events: &[ReplicatedEvent]) {
    let temp = tempfile::TempDir::new().unwrap();
    let repo = open(temp.path()).await;
    let last = events.len() as u64;
    assert_eq!(
        apply_replicated_batch(&repo.core, events, 0, ApplyPolicy::Trusted)
            .await
            .unwrap(),
        ApplyOutcome::Applied {
            local_version: last
        }
    );

    let info = repo.tx_info_store().await.unwrap();
    let bookmark = load_bookmark_v3(&info).await.unwrap().unwrap();
    assert_eq!(bookmark.bookmark, last);
    assert_eq!(bookmark.outstanding_receipt, None);

    let history = repo.raw_store("__history__items").await.unwrap();
    for event in events {
        let version = event.event.commit_version;
        for change in &event.event.changes {
            let row = history
                .get(RecordKey::from_slice(&encode_version_key(
                    &change.key,
                    version,
                )))
                .await
                .unwrap_or_else(|error| panic!("row of version {version} is missing: {error}"));
            // Not `assert_eq!`: a failure would print megabytes.
            assert!(
                Some(&row) == change.value.as_ref(),
                "row of version {version} differs"
            );
        }
    }

    drop(history);
    drop(info);
    let handle = repo.changefeed().await.unwrap();
    handle.feed.shutdown_and_wait().await.unwrap();
}

#[tokio::test]
async fn a_batch_above_the_receipt_size_is_cut_by_bytes() {
    let events: Vec<_> = (1..=4).map(|version| event(version, 1, 3 * MIB)).collect();
    applies_whole(&events).await;
}

#[tokio::test]
async fn one_event_above_the_target_size_is_applied() {
    // Held twice by its receipt, so well above the target.
    const { assert!(2 * 6 * MIB > TARGET_RECEIPT_BYTES) };
    applies_whole(&[event(1, 1, 16), event(2, 1, 6 * MIB), event(3, 1, 16)]).await;
}

#[tokio::test]
async fn one_transaction_of_more_operations_than_a_batch_has_events_is_applied() {
    applies_whole(&[event(1, MAX_RECEIPT_EVENTS + 904, 16)]).await;
}

//! The follower receipt path notifies the tail waiters of its repository after a batch is
//! published (`receipt/apply.rs`, the `broadcast_changefeed_events` call after publication).

use std::path::Path;
use std::time::Duration;

use shamir_storage::types::RecordKey;
use shamir_test_diag::FlakeGuard;
use shamir_tx::{ChangeOp, ChangelogEvent, RecordChange};
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::TableConfig;
use crate::tx::apply_replicated::{apply_replicated_batch, ApplyOutcome, ApplyPolicy};
use crate::tx::ReplicatedEvent;

fn event(leader_version: u64, id: u8) -> ReplicatedEvent {
    ReplicatedEvent {
        event: ChangelogEvent {
            repo: "leader".into(),
            commit_version: leader_version,
            tx_id: leader_version,
            actor: Actor::System,
            timestamp_ns: 0,
            changes: vec![RecordChange {
                table: "items".into(),
                key: RecordId([id; 16]).to_bytes(),
                op: ChangeOp::Put,
                value: Some(InnerValue::Str(format!("row-{id}")).to_bytes().unwrap()),
            }],
            table_incarnations: Vec::new(),
        },
        field_bindings: Vec::new(),
    }
}

async fn open(path: &Path, name: &str) -> RepoInstance {
    RepoInstance::from_factory(
        name.into(),
        BoxRepoFactory::fjall_raw(path),
        vec![TableConfig::new("items")],
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn follower_batch_apply_wakes_an_armed_tail_waiter_with_the_batch_readable() {
    let guard = FlakeGuard::with_watchdog(
        "follower_batch_apply_wakes_tail_waiter",
        Duration::from_secs(10),
    );
    let temp = tempfile::TempDir::new().unwrap();
    let name = format!(
        "follower-notify-{}",
        temp.path().display().to_string().replace('\\', "_")
    );
    let repo = open(temp.path(), &name).await;
    let handle = repo.changefeed().await.unwrap();
    let notify = repo.changelog_tail_notify().unwrap();
    let mut wake = Box::pin(notify.notified_owned());
    wake.as_mut().enable();
    guard.mark("armed");

    assert_eq!(
        apply_replicated_batch(
            &repo.core,
            &[event(1, 1), event(2, 2)],
            0,
            ApplyPolicy::Trusted
        )
        .await
        .unwrap(),
        ApplyOutcome::Applied { local_version: 2 }
    );
    guard.mark("applied");

    // Nothing else wakes the waiter, so the limit is a hang guard, not a timing oracle: a missing
    // notify after the batch fails here.
    tokio::time::timeout(Duration::from_secs(4), &mut wake)
        .await
        .expect("no tail notification after the follower batch: the broadcast call is missing");
    guard.mark("woken");

    let journal = repo.follower_journal_store().await.unwrap();
    for version in [1u64, 2] {
        assert!(
            journal
                .get(RecordKey::from_slice(&version.to_be_bytes()))
                .await
                .is_ok(),
            "journal row {version} must be readable when the wake arrives"
        );
    }
    guard.mark("batch-readable");

    handle.feed.shutdown_and_wait().await.unwrap();
}

//! #2626: fail-stop regressions for a failed UNWRITTEN-PROOF commit on the
//! pre-Prepared exhaustion path. Both fault modes (plain `Err`, unresolved
//! `Uncertain`) must fence the repo: typed reopen error, armed guard
//! retained, ordinary writes refused, and clean ordinary state after a
//! physical reopen.

use shamir_engine_table::TableManager;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::meta::repl::bookmark_v3::load_bookmark_v3;
use crate::tx::apply_replicated::follower_durability::test_seam::{
    self, Phase, UnwrittenProofFault,
};
use crate::tx::apply_replicated::{apply_replicated_batch, ApplyPolicy};

use super::receipt_apply_tests::{close, event, history_row, key_bytes, open, repo_name};

/// Bounded ordinary write. `TableManager::set` is documented NOT
/// cancel-safe, so the write runs in a spawned task and the timeout bounds
/// only the test's wait on the `JoinHandle` — expiry cancels nothing.
async fn bounded_set(table: &TableManager, id: RecordId, value: InnerValue) -> DbResult<bool> {
    let table = table.clone();
    let mut write = tokio::spawn(async move { table.set(id, &value).await });
    match tokio::time::timeout(Duration::from_secs(10), &mut write).await {
        Ok(joined) => joined.expect("writer task must not panic"),
        Err(_) => panic!("ordinary write did not terminate within its bound"),
    }
}

/// One valid map row (a `Str` field under the table's interned key), so a
/// fenced refusal can never be confused with row validation.
async fn row(table: &TableManager, value: &str) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut fields = new_map();
    fields.insert(
        interner.touch_ind("v").unwrap().into_key(),
        InnerValue::Str(value.into()),
    );
    InnerValue::Map(fields)
}

async fn assert_proof_fault_fails_stops(fault: UnwrittenProofFault, tag: &str, expect: &str) {
    let temp = tempfile::TempDir::new().unwrap();
    let name = repo_name(tag, temp.path());
    let repo = open(temp.path(), &name).await;
    let key1 = key_bytes(1).await;

    // Sticky `BeforePrepared` exhausts the 3 Storage retries BEFORE the
    // Prepared submission (so `submitted` is false and the proof commit
    // runs); the one-shot proof fault fires on that exhausted attempt.
    let hook = Arc::new(test_seam::Hook::default());
    *hook.fail_after.lock().unwrap() = Some(Phase::BeforePrepared);
    hook.fail_after_sticky.store(true, Ordering::Release);
    *hook.fail_unwritten_proof.lock().unwrap() = Some(fault);
    test_seam::install(&name, Arc::clone(&hook));
    let error = apply_replicated_batch(&repo.core, &[event(1, 1)], 0, ApplyPolicy::Trusted)
        .await
        .unwrap_err();
    test_seam::remove(&name);

    let message = match &error {
        DbError::RepoRequiresReopen(message) => message.clone(),
        other => panic!("expected RepoRequiresReopen, got {other:?}"),
    };
    assert!(message.contains(&name), "repo context missing: {message}");
    assert!(message.contains(expect), "{expect} missing: {message}");

    // Fail stop: gate fenced, the armed guard retained, no reservation, and
    // the interrupted batch left nothing behind.
    let gate = repo.tx_gate().await.unwrap();
    assert!(gate.requires_reopen());
    assert_eq!(gate.last_committed(), 0);
    assert_eq!(gate.durable_watermark(), 0);
    assert_eq!(repo.receipt_worker_parked_guards().await, Some(1));
    assert!(!repo.write_domain().has_outstanding_reservation());
    assert!(history_row(&repo, &key1, 1).await.is_none());

    // A bounded subsequent ordinary write is refused with the same typed
    // error and no further apply/allocates happen.
    let table = repo.get_table("items").await.unwrap();
    let blocked = bounded_set(&table, RecordId([9; 16]), row(&table, "blocked").await).await;
    assert!(
        matches!(&blocked, Err(DbError::RepoRequiresReopen(_))),
        "fenced ordinary write must be refused: {blocked:?}"
    );
    drop(table);
    let retry = apply_replicated_batch(&repo.core, &[event(2, 2)], 0, ApplyPolicy::Trusted).await;
    assert!(
        matches!(retry, Err(DbError::RepoRequiresReopen(_))),
        "repo must stay fail-stopped: {retry:?}"
    );
    assert_eq!(gate.version_allocation_high_water_mark(), 1);

    // Physical reopen: ordinary records intact (the interrupted versions
    // were never written) and an ordinary write works, reading back EXACTLY.
    close(repo).await;
    let repo = open(temp.path(), &name).await;
    let gate = repo.tx_gate().await.unwrap();
    assert!(!gate.requires_reopen());
    assert_eq!(gate.last_committed(), 0);
    assert!(history_row(&repo, &key1, 1).await.is_none());
    let info = repo.tx_info_store().await.unwrap();
    let v3 = load_bookmark_v3(&info).await.unwrap().unwrap();
    assert_eq!(v3.bookmark, 0);
    assert_eq!(v3.outstanding_receipt, None);
    drop(info);
    let table = repo.get_table("items").await.unwrap();
    let stored = row(&table, "after-reopen").await;
    assert!(bounded_set(&table, RecordId([9; 16]), stored.clone())
        .await
        .unwrap());
    assert_eq!(table.get(RecordId([9; 16])).await.unwrap(), stored);
    drop(table);
    close(repo).await;
}

#[tokio::test]
async fn proof_commit_plain_err_fails_stops_and_fences_writes() {
    assert_proof_fault_fails_stops(
        UnwrittenProofFault::PlainErr,
        "receipt-proof-plain",
        "unwritten-proof",
    )
    .await;
}

#[tokio::test]
async fn proof_commit_unresolved_uncertain_also_fences_writes() {
    assert_proof_fault_fails_stops(
        UnwrittenProofFault::UnresolvedUncertain,
        "receipt-proof-uncertain",
        "uncertain",
    )
    .await;
}

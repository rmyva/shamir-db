//! Tests for transactional batch execution (SI happy path, TxOutcome mapping).

use std::rc::Rc;

use futures::StreamExt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;

use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::tx::tx_outcome::MaterializationState;

use super::super::common::TxTestResolver;
use crate::query::batch::tests::executor::common::test_repo_scope;

// ── field-id dictionary scope ───────────────────────────────────────

/// Builds a per-repo `LocalFieldDictionary` from the REAL `users` table
/// interner: touches/persists only the `name` spelling the test writes and
/// publishes its interner key id as the `FieldId` scope.
async fn users_interner_scope(repo: &crate::repo::RepoInstance) -> Rc<LocalFieldDictionary> {
    let tbl = repo.get_table("users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    let id = match interner.touch_ind("name").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    dict.touch("name", FieldId::new(id).expect("interner ids are nonzero"))
        .expect("valid field id");
    tbl.interner().persist().await.unwrap();
    Rc::new(dict)
}

// ============================================================================
// execute_batch — transactional SI happy path
// ============================================================================

#[tokio::test]
async fn execute_batch_transactional_si_happy_path() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();

    let scope = users_interner_scope(&repo).await;

    let resolver = TxTestResolver { repo: repo.clone() };
    let wire_scope = test_repo_scope(&repo, "main").await;

    let mut b = Batch::new();
    b.id(1);
    b.transactional();
    b.try_insert(
        "ins",
        write::insert("users")
            .row(doc().set("name", "alice").unwrap())
            .row(doc().set("name", "bob").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let request = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let response = execute_batch(&request, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let info = response.transaction.expect("transaction info present");
    assert_eq!(info.status, TransactionStatus::Committed);
    assert!(info.tx_id > 0);
    assert!(info.commit_version.unwrap_or(0) > 0);
    // Happy path: projections applied inline (`MaterializationState::Complete`)
    // is threaded to the client as materialized=true.
    assert!(
        info.materialized,
        "inline-materialized commit must report materialized=true"
    );

    // Outside the tx, observer reads see the committed records.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(batch) = stream.next().await {
        count += batch.unwrap().len();
    }
    assert_eq!(count, 2, "outside observer must see 2 committed records");
}

// ============================================================================
// A1 — executor maps the commit's MaterializationState to TransactionInfo.
//
// The happy path above proves the `Complete` case end-to-end through a real
// `commit_tx`. A `Deferred` outcome only arises when a projection sub-phase
// fails AFTER the commit point — that fault-injection seam lives in
// `tx::commit::materialize`, which this agent does not own. So we pin the
// executor's mapping (`outcome.materialized()` → `TransactionInfo::committed`)
// directly against a hand-built `TxOutcome` for both states.
// ============================================================================

/// The mapping the executor performs at the commit-success arm of
/// `execute_transactional` (executor.rs). Kept in lock-step with the
/// production call site.
fn map_outcome_to_info(
    outcome: &crate::tx::TxOutcome,
) -> shamir_query_types::batch::TransactionInfo {
    shamir_query_types::batch::TransactionInfo::committed(
        outcome.tx_id,
        outcome.snapshot_version,
        outcome.commit_version,
        outcome.materialized(),
    )
    .with_visibility(outcome.visibility)
}

#[test]
fn published_durability_error_maps_to_committed_metadata() {
    for materialization in [
        crate::tx::tx_outcome::MaterializationState::Complete,
        crate::tx::tx_outcome::MaterializationState::Deferred,
    ] {
        for visibility in [
            shamir_query_types::batch::VisibilityState::Visible,
            shamir_query_types::batch::VisibilityState::Pending {
                visible_through: 100,
                blocking_version: 101,
                reason: shamir_query_types::batch::VisibilityPendingReason::Timeout,
            },
        ] {
            let error = crate::tx::CommitError::WalDurability {
                commit_version: 107,
                materialization,
                visibility,
            };
            // Production helper: a default-visible mapping would lose pending.
            let info = error.into_transaction_info(11, 100);
            assert_eq!(info.status, TransactionStatus::Committed);
            assert_eq!(info.tx_id, 11);
            assert_eq!(info.snapshot_version, Some(100));
            assert_eq!(info.commit_version, Some(107));
            assert_eq!(info.reason, None);
            // `committed_with_error` publishes the commit error as the typed
            // registered durability wire fault.
            assert_eq!(
                info.error,
                Some(WireFault::code(WireFaultCode::WalDurability)),
                "wal_durability must be published as the typed commit error"
            );
            assert_eq!(info.visibility, Some(visibility));
            assert_eq!(
                info.materialized,
                materialization == crate::tx::tx_outcome::MaterializationState::Complete,
            );
        }
    }
    let info = crate::tx::CommitError::WalRequiresReopen.into_transaction_info(12, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    // The abort `reason` is typed as a `WireFault` carrying the
    // classification set by `TransactionInfo::aborted`; the stable
    // `wal_requires_reopen` code survives in `abort_code`.
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::WalRequiresReopen)),
        "aborted outcome must carry the aborted-outcome wire fault reason"
    );
    assert_eq!(
        info.abort_code,
        Some(WireFaultCode::WalRequiresReopen as u64),
        "wal_requires_reopen has a stable code and must publish abort_code"
    );
    assert_eq!(info.error, None);
    assert_eq!(info.commit_version, None);
    assert_eq!(info.snapshot_version, None);
}

#[test]
fn rv_types_2eb39dfd_interner_quota_storage_error_keeps_typed_abort_reason() {
    let error =
        crate::tx::CommitError::Storage(shamir_storage::error::DbError::InternerQuotaExceeded {
            repo: "repo-17".to_string(),
            kind: shamir_types::core::interner::InternerQuotaKind::Names,
            limit: 7,
        });
    let info = error.into_transaction_info(13, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    // `reason` is typed as a `WireFault` (constructor classification); the
    // stable interner-quota classification must survive in `abort_code`.
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::Internal)),
        "aborted outcome must carry the aborted-outcome wire fault reason"
    );
    assert_eq!(
        info.abort_code,
        Some(WireFaultCode::Internal as u64),
        "interner quota aborts expose the fixed safe code through abort_code"
    );
}

#[test]
fn uncoded_storage_abort_has_no_abort_code() {
    let info = crate::tx::CommitError::Storage(shamir_storage::error::DbError::Validation(
        "invalid value".into(),
    ))
    .into_transaction_info(14, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    // Uncoded (commit-time validation) storage aborts carry the typed
    // `validation` fault in `reason`; `abort_code` mirrors its code.
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::Validation)),
        "aborted outcome must carry the aborted-outcome wire fault reason"
    );
    assert_eq!(info.abort_code, Some(WireFaultCode::Validation as u64));
}

#[test]
fn deferred_outcome_maps_to_materialized_false() {
    let complete = crate::tx::TxOutcome {
        tx_id: 11,
        snapshot_version: 100,
        commit_version: 101,
        materialization: MaterializationState::Complete,
        visibility: shamir_query_types::batch::VisibilityState::Visible,
        background: None,
    };
    let deferred = crate::tx::TxOutcome {
        tx_id: 12,
        snapshot_version: 100,
        commit_version: 102,
        materialization: MaterializationState::Deferred,
        visibility: shamir_query_types::batch::VisibilityState::Visible,
        background: None,
    };

    let complete_info = map_outcome_to_info(&complete);
    assert!(complete_info.is_committed());
    assert!(
        complete_info.materialized,
        "Complete must map to materialized=true"
    );

    let deferred_info = map_outcome_to_info(&deferred);
    assert!(
        deferred_info.is_committed(),
        "a deferred commit is still COMMITTED, not aborted"
    );
    assert!(
        !deferred_info.materialized,
        "Deferred must map to materialized=false"
    );
}

// RV-WAL-3B29232E: an indeterminate WAL outcome maps to status
// "indeterminate" with the ATTEMPTED commit_version and the
// `wal_outcome_unknown` error — no success claim, never aborted.
#[test]
fn rv_wal_3b29232e_unknown_outcome_is_indeterminate_not_aborted() {
    let info = crate::tx::CommitError::WalOutcomeUnknown {
        commit_version: 107,
    }
    .into_transaction_info(12, 100);
    assert_eq!(info.status, TransactionStatus::Indeterminate);
    assert_eq!(info.reason, None);
    assert_eq!(info.commit_version, Some(107));
    assert_eq!(info.snapshot_version, Some(100));
    assert_eq!(info.visibility, None);
    assert_eq!(
        info.error,
        Some(WireFault::code(WireFaultCode::Internal)),
        "indeterminate outcome must carry the constructor wire fault error"
    );
    assert_eq!(info.validate(), Ok(()));
    assert!(!info.is_committed());
    assert!(info.is_indeterminate());
}

//! Duration precision at the actual Authorized -> root scope seam.

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::filter;
use shamir_query_builder::write::{self, doc};
use shamir_query_types::batch::{BatchLimits, ExecPolicy};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use super::dos_gate_tests::{count_rows, interned_scope, RepoResolver};
use crate::query::batch::execution_deadline::with_viewed_rows_scope_for_test;
use crate::query::batch::tests::executor::common::test_repo_scope;
use crate::query::batch::{execute_batch_unchecked as execute_batch, Authorized, BatchError};
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::TableConfig;

#[test]
fn fractional_cap_is_exact_and_does_not_change_wire_limits() {
    let request = Batch::new().build();
    let cap = Duration::from_nanos(123_456_789);
    let known_now = Instant::now();
    let auth = Authorized::unchecked(&request, Actor::System, "test")
        .with_deadline_cap_at_for_test(known_now, cap);
    let scope = auth.root_scope();
    // This is the deadline checked by the scope, not its error-budget metadata.
    assert_eq!(
        scope.cap_deadline(),
        Some(known_now.checked_add(cap).expect("small cap fits Instant")),
    );
    assert_eq!(scope.capped_budget(), Some(cap));
    assert_eq!(scope.limits(), &request.limits);
}

#[test]
fn request_and_policy_clamp_budget_metadata_with_independent_time_enforcement() {
    for (request_secs, policy_secs, expected) in [(2, 7, 2), (7, 2, 2), (0, 7, 1)] {
        let mut batch = Batch::new();
        batch.limits(BatchLimits {
            max_execution_time_secs: request_secs,
            ..BatchLimits::default()
        });
        let request = batch.build();
        let policy = ExecPolicy {
            read_visibility_timeout_ms: 5000,
            caps: BatchLimits {
                max_execution_time_secs: policy_secs,
                ..BatchLimits::CEILING
            },
            enforce_result_size: false,
            max_reply_bytes: None,
        };
        let auth = Authorized::unchecked(&request, Actor::System, "test")
            .with_policy(policy)
            .with_deadline_cap(Duration::from_secs(5));
        assert_eq!(
            auth.root_scope().capped_budget(),
            Some(Duration::from_secs(expected)),
        );
    }
}

#[test]
fn zero_duration_expires_immediately_but_uncapped_zero_secs_keeps_legacy_minimum() {
    let mut batch = Batch::new();
    batch.limits(BatchLimits {
        max_execution_time_secs: 0,
        ..BatchLimits::default()
    });
    let request = batch.build();
    let uncapped = Authorized::unchecked(&request, Actor::System, "test").root_scope();
    assert_eq!(uncapped.capped_budget(), None);
    let capped = Authorized::unchecked(&request, Actor::System, "test")
        .with_deadline_cap(Duration::ZERO)
        .root_scope();
    assert_eq!(capped.capped_budget(), Some(Duration::ZERO));
    assert!(matches!(
        capped.check(),
        Err(BatchError::ExecutionTimedOut { budget_secs: 0 }),
    ));
}

#[test]
fn read_visibility_budget_is_capped_without_millisecond_rounding() {
    let request = Batch::new().build();
    let exact = Duration::from_nanos(123_456_789);
    let now = Instant::now();
    let auth = Authorized::unchecked(&request, Actor::System, "test")
        .with_policy(ExecPolicy {
            read_visibility_timeout_ms: 9000,
            ..ExecPolicy::EMBEDDED
        })
        .with_deadline_cap_at_for_test(now, exact);
    let scope = auth.root_scope();
    assert_eq!(scope.read_visibility_budget_at_for_test(now), exact);
    assert_eq!(
        scope.read_visibility_budget_at_for_test(now + exact),
        Duration::ZERO,
    );
    let zero = Authorized::unchecked(&request, Actor::System, "test")
        .with_policy(ExecPolicy {
            read_visibility_timeout_ms: 0,
            ..ExecPolicy::EMBEDDED
        })
        .root_scope();
    assert_eq!(zero.read_visibility_budget_at_for_test(now), Duration::ZERO);
}

/// More rows than one collecting-scan portion (`SCAN_BATCH` = 1000 in the
/// table layer), so an unconditional UPDATE/DELETE's collection has a
/// deadline checkpoint BETWEEN portions.
const COLLECTION_ROWS: i64 = 2_000;

/// `{n, v}` rows seeded with their record ids, so the failed-update
/// assertion can read each row back by id.
async fn seed_collection_table(
    repo: &RepoInstance,
) -> Vec<(shamir_types::types::record_id::RecordId, InnerValue)> {
    let tbl = repo.get_table("users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let n = interner.touch_ind("n").unwrap().into_key();
    let v = interner.touch_ind("v").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    let mut seeded = Vec::new();
    for value in 0..COLLECTION_ROWS {
        let mut row = new_map();
        row.insert(n.clone(), InnerValue::Int(value));
        row.insert(v.clone(), InnerValue::Int(0));
        let row = InnerValue::Map(row);
        let id = tbl.insert(&row).await.unwrap();
        seeded.push((id, row));
    }
    seeded
}

/// An unconditional UPDATE over the whole seeded table (real collecting
/// scan, real `max_execution_time_secs` from the request limits).
fn collection_update(scope: &Rc<dyn FieldResolver>) -> shamir_query_types::write::UpdateOp {
    write::update("users")
        .scoped(Rc::clone(scope))
        .set(doc().set("v", 7_i64).unwrap())
        .build()
        .unwrap()
}

/// A DELETE matching every seeded row through a real scan.
fn collection_delete(scope: &Rc<dyn FieldResolver>) -> shamir_query_types::write::DeleteOp {
    write::delete("users")
        .scoped(Rc::clone(scope))
        .where_(filter::gte(scope.as_ref(), "n", 0_i64).unwrap())
        .build()
        .unwrap()
}

/// #2596 — the row COLLECTION of an unconditional UPDATE and DELETE honors
/// `max_execution_time_secs`: with the 1-second budget spent, the collection
/// stops at the next portion boundary (deterministic, via the task-local
/// viewed-rows scope — no sleeps), answers
/// `ExecutionTimedOut { budget_secs: 1 }`, and the tx's Err arm commits
/// nothing — the table keeps every row with its original `v`.
#[tokio::test]
async fn unconditional_write_collection_times_out_mid_scan_and_writes_nothing() {
    let repo = RepoInstance::from_factory(
        "test".into(),
        BoxRepoFactory::in_memory(),
        vec![TableConfig::new("users")],
    )
    .await
    .unwrap();
    let seeded = seed_collection_table(&repo).await;
    let tbl = repo.get_table("users").await.unwrap();
    let plain = RepoResolver { repo: repo.clone() };
    let wire_scope = test_repo_scope(&repo, "main").await;
    let scope = interned_scope(&repo, "users", &["n", "v"]).await;

    let mut batch = Batch::new();
    batch.transactional().return_all().limits(BatchLimits {
        max_execution_time_secs: 1,
        ..BatchLimits::default()
    });
    batch.op("upd", collection_update(&scope));
    let update_req = {
        batch.scopes([wire_scope.clone()]);
        batch.build()
    };

    // (a) mid-collection timeout, echoing the REAL 1-second budget.
    let (result, viewed) = with_viewed_rows_scope_for_test(execute_batch(
        &update_req,
        &plain,
        None,
        None,
        Actor::System,
        "test",
    ))
    .await;
    let err = result.expect_err("the collection past its budget must time out, not complete");
    assert!(
        matches!(err, BatchError::ExecutionTimedOut { budget_secs: 1 }),
        "expected ExecutionTimedOut{{budget_secs:1}}, got {err:?}"
    );

    // (b) NON-VACUITY: the collection provably ran PAST its first portion
    // (the meter counted rows) before the next checkpoint fired, and stopped
    // before the last one.
    let examined = viewed.load(Ordering::SeqCst);
    assert!(
        examined > 0 && examined < COLLECTION_ROWS as u64,
        "the deadline must fire between collection portions — examined \
         {examined} of {COLLECTION_ROWS} rows"
    );

    // (c) NO WRITES: the timed-out collection staged nothing that committed.
    // Every seeded row is still there with its ORIGINAL value (`v == 0`,
    // never the update's `v == 7`) — read back row by row through the tx-free
    // committed state.
    assert_eq!(seeded.len(), COLLECTION_ROWS as usize);
    for (id, row) in &seeded {
        assert_eq!(
            &tbl.get(*id).await.unwrap(),
            row,
            "row {id:?} must be untouched after the timed-out update"
        );
    }

    // (e) the DELETE's collection is bounded the same way.
    let mut batch = Batch::new();
    batch.transactional().return_all().limits(BatchLimits {
        max_execution_time_secs: 1,
        ..BatchLimits::default()
    });
    batch.op("del", collection_delete(&scope));
    let delete_req = {
        batch.scopes([wire_scope.clone()]);
        batch.build()
    };
    let (result, viewed) = with_viewed_rows_scope_for_test(execute_batch(
        &delete_req,
        &plain,
        None,
        None,
        Actor::System,
        "test",
    ))
    .await;
    let err = result.expect_err("the delete's collection past its budget must time out");
    assert!(
        matches!(err, BatchError::ExecutionTimedOut { budget_secs: 1 }),
        "expected ExecutionTimedOut{{budget_secs:1}}, got {err:?}"
    );
    let examined = viewed.load(Ordering::SeqCst);
    assert!(
        examined > 0 && examined < COLLECTION_ROWS as u64,
        "the delete's deadline must fire between portions — examined \
         {examined} of {COLLECTION_ROWS} rows"
    );
    assert_eq!(
        count_rows(&repo, "users").await,
        COLLECTION_ROWS as usize,
        "a timed-out delete must leave the data untouched"
    );
}

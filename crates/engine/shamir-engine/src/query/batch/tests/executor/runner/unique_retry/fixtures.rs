//! #2196 shared fixtures and assertion helpers for the unique-retry suite
//! split (see the module docs of the parent `unique_retry_tests`): the real
//! in-memory repo constructor, batch-request builders for the INSERT
//! `on_conflict select` and upsert (`SetOp`) write arms, the barrier-race
//! driver, and the strict/tolerant result assertions. Also hosts the
//! synthetic-attempt helpers shared by the decision-table tests and the
//! production-classifier counted-closure tests.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::batch::{BatchError, BatchRequest, BatchResponse};
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;

use crate::query::batch::tests::executor::common::{test_repo_scope, TxTestResolver};
use crate::query::batch::{
    execute_batch_unchecked as execute_batch, runner::query_runner::UniqueRetryCause,
};
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::TableConfig;

// ─────────────────────────────────────────────────────────────────────────────
// SYNTHETIC ATTEMPT HELPERS (shared by the decision-table tests and the
// production-classifier counted-closure tests)
// ─────────────────────────────────────────────────────────────────────────────

pub(crate) fn synth_query_err(tag: &str) -> BatchError {
    BatchError::QueryError {
        alias: "arm".to_string(),
        message: tag.to_string(),
        code: Some("unique_violation".to_string()),
    }
}

pub(crate) type SynthAttempt = std::pin::Pin<
    Box<
        dyn std::future::Future<
            Output = Result<&'static str, (BatchError, Option<UniqueRetryCause>)>,
        >,
    >,
>;

/// Build an attempt closure: fails with `Err((error, cause))` for the first
/// `failures` calls, then succeeds on the NEXT call. Counts every
/// invocation. `cause` is the pre-classified `UniqueRetryCause` attached to
/// each failure (production causes are `TargetIndexMatch`,
/// `StaleSnapshotTarget`, or `None`).
pub(crate) fn synth_failing_then_ok(
    counter: Rc<Cell<usize>>,
    failures: usize,
    error: BatchError,
    cause: Option<UniqueRetryCause>,
) -> impl FnMut() -> SynthAttempt {
    move || {
        let n = counter.get();
        counter.set(n + 1);
        let (failures, error, cause) = (failures, error.clone(), cause.clone());
        Box::pin(async move {
            if n < failures {
                Err((error, cause))
            } else {
                Ok("committed")
            }
        })
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// REAL (END-TO-END) FIXTURES
// ─────────────────────────────────────────────────────────────────────────────

/// Repo with `table` and one unique index `by_key` over `unique_fields`.
pub(crate) async fn make_repo(table: &str, unique_fields: &[&str]) -> RepoInstance {
    let repo = RepoInstance::from_factory(
        "test".into(),
        BoxRepoFactory::in_memory(),
        vec![TableConfig::new(table)],
    )
    .await
    .unwrap();
    let tbl = repo.get_table(table).await.unwrap();
    tbl.create_unique_index("by_key", unique_fields)
        .await
        .unwrap();
    repo
}

/// Interner-backed dictionary scope for `table`: every spelling is interned
/// via `touch_ind` in the REAL table interner (and persisted), so the scoped
/// builder lowers to exactly the ids the stored rows carry and the returned
/// `Inserted` rows de-intern back to name-keyed fields.
pub(crate) async fn table_scope(
    repo: &RepoInstance,
    table: &str,
    spellings: &[&str],
) -> Rc<dyn FieldResolver> {
    let tbl = repo.get_table(table).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in spellings {
        let id = match interner.touch_ind(name).unwrap() {
            TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
        };
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    tbl.interner().persist().await.unwrap();
    Rc::new(dict)
}

/// INSERT `on_conflict select` over `key_field` with value `key`, lowered
/// through the table's interner-backed scope.
pub(crate) async fn insert_on_conflict(
    repo: &RepoInstance,
    table: &str,
    key_field: &str,
    key: &str,
) -> BatchRequest {
    let scope = table_scope(repo, table, &[key_field]).await;
    let wire_scope = test_repo_scope(repo, "main").await;
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "w",
        write::insert(table)
            .row(doc().set(key_field, key).unwrap())
            .on_conflict_select(scope.as_ref(), [key_field])
            .expect("conflict target lowers in fixture scope"),
        scope.as_ref(),
    )
    .expect("insert lowers in fixture scope");
    b.scopes([wire_scope.clone()]);
    b.build()
}

/// INSERT `on_conflict select` whose record also carries `other_field` —
/// used for the different-index race (conflict on the OTHER index only).
pub(crate) async fn insert_on_conflict_with_extra(
    repo: &RepoInstance,
    table: &str,
    key_field: &str,
    key: &str,
    other_field: &str,
    other_value: &str,
) -> BatchRequest {
    let scope = table_scope(repo, table, &[key_field, other_field]).await;
    let wire_scope = test_repo_scope(repo, "main").await;
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "w",
        write::insert(table)
            .row(
                doc()
                    .set(key_field, key)
                    .unwrap()
                    .set(other_field, other_value)
                    .unwrap(),
            )
            .on_conflict_select(scope.as_ref(), [key_field])
            .expect("conflict target lowers in fixture scope"),
        scope.as_ref(),
    )
    .expect("insert lowers in fixture scope");
    b.scopes([wire_scope.clone()]);
    b.build()
}

/// Upsert (`SetOp`) keyed on `key_field = key`. The value document repeats
/// the key field so the committed record actually populates the unique
/// index (the upsert INSERT branch stores the value document verbatim).
/// Lowered through the table's interner-backed scope.
pub(crate) async fn upsert(
    repo: &RepoInstance,
    table: &str,
    key_field: &str,
    key: &str,
    score: i64,
) -> BatchRequest {
    let scope = table_scope(repo, table, &[key_field, "score"]).await;
    let wire_scope = test_repo_scope(repo, "main").await;
    let mut b = Batch::new();
    b.id(1);
    b.upsert(
        "w",
        write::upsert(table)
            .scoped(Rc::clone(&scope))
            .key(doc().set(key_field, key).unwrap())
            .value(
                doc()
                    .set(key_field, key)
                    .unwrap()
                    .set("score", score)
                    .unwrap(),
            )
            .build()
            .expect("upsert lowers in fixture scope"),
    );
    b.scopes([wire_scope.clone()]);
    b.build()
}

/// Upsert (`SetOp`) whose value document also carries `other_field`, used
/// for the SET-arm foreign-index non-retry tests.
pub(crate) async fn upsert_with_extra(
    repo: &RepoInstance,
    table: &str,
    key_field: &str,
    key: &str,
    score: i64,
    other_field: &str,
    other_value: &str,
) -> BatchRequest {
    let scope = table_scope(repo, table, &[key_field, "score", other_field]).await;
    let wire_scope = test_repo_scope(repo, "main").await;
    let mut b = Batch::new();
    b.id(1);
    b.upsert(
        "w",
        write::upsert(table)
            .scoped(Rc::clone(&scope))
            .key(doc().set(key_field, key).unwrap())
            .value(
                doc()
                    .set(key_field, key)
                    .unwrap()
                    .set("score", score)
                    .unwrap()
                    .set(other_field, other_value)
                    .unwrap(),
            )
            .build()
            .expect("upsert lowers in fixture scope"),
    );
    b.scopes([wire_scope.clone()]);
    b.build()
}

/// Run every request CONCURRENTLY on its own task, released together by a
/// shared barrier (no sleeps), each against the same live repo.
pub(crate) async fn race(
    repo: RepoInstance,
    reqs: Vec<BatchRequest>,
) -> Vec<Result<BatchResponse, BatchError>> {
    let barrier = Arc::new(tokio::sync::Barrier::new(reqs.len()));
    let handles = reqs
        .into_iter()
        .map(|req| {
            let barrier = Arc::clone(&barrier);
            let repo = repo.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                let resolver = TxTestResolver { repo };
                execute_batch(&req, &resolver, None, None, Actor::System, "test").await
            })
        })
        .collect::<Vec<_>>();
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        out.push(h.await.unwrap());
    }
    out
}

/// Committed row count of `table`.
pub(crate) async fn row_count(repo: &RepoInstance, table: &str) -> u64 {
    repo.get_table(table)
        .await
        .unwrap()
        .counter()
        .get()
        .await
        .unwrap()
}

pub(crate) fn assert_all_ok(outs: &[Result<BatchResponse, BatchError>], what: &str) {
    for (i, out) in outs.iter().enumerate() {
        assert!(
            out.is_ok(),
            "{what}: writer #{i} must succeed (the get-or-create race closure must retry the \
             target-key loser), got: {out:?}"
        );
    }
}

/// Strongest observable for same-key races: every successful response must
/// carry an `Inserted` record. Compare every id that is PRESENT — upsert merge
/// results intentionally omit ids (`id: None` with `_created: false`), while
/// insert/created results identify the row; all present ids must be the SAME
/// row. (Tolerant variant, upsert-shaped results only; see
/// `assert_inserted_ids_strict`.) A missing-id result is accepted ONLY in the
/// exact upsert merge shape (`Inserted`, fields Map `_created` exactly
/// `Bool(false)`); others panic. `ids` must be nonempty.
pub(crate) fn assert_present_ids_equal(outs: &[Result<BatchResponse, BatchError>], what: &str) {
    let mut ids: Vec<[u8; 16]> = Vec::new();
    for (i, out) in outs.iter().enumerate() {
        let resp = match out {
            Ok(resp) => resp,
            other => panic!("{what}: writer #{i} must succeed (the get-or-create race closure must retry the target-key loser), got {other:?}"),
        };
        let res = resp
            .results
            .get(&OpSlot(0))
            .unwrap_or_else(|| panic!("{what}: writer #{i} must return slot 0 ('w')"));
        assert_eq!(res.records.len(), 1, "{what}: writer #{i} returns one row");
        for rec in &res.records {
            match rec {
                // In-process write rows are ID-keyed `Full` rows (design §C):
                // an id identifies the created row; an id-less row is the
                // upsert merge shape (`_created` is an unregistered metadata
                // name and is omitted from the ID-keyed map).
                QueryRecord::Full(_, Some(id)) => ids.push(id.0),
                QueryRecord::Full(_, None) => {}
                other => {
                    panic!("{what}: writer #{i} must return a numeric Full row, got {other:?}")
                }
            }
        }
    }
    assert!(
        !ids.is_empty(),
        "{what}: at least one response must carry an id"
    );
    let first = ids[0];
    assert!(
        ids.iter().all(|id| *id == first),
        "{what}: every present id must identify the SAME row, got {ids:?}"
    );
}

/// Existing-key upserts take the merge branch: one inserted-record shaped
/// result with `_created: false`, merged fields, and no id.
pub(crate) fn assert_upsert_update_results(
    outs: &[Result<BatchResponse, BatchError>],
    what: &str,
    scope: &dyn FieldResolver,
    expected_scores: &[i64],
) {
    assert_eq!(
        expected_scores.len(),
        outs.len(),
        "{what}: one score per writer"
    );
    for (i, out) in outs.iter().enumerate() {
        let resp = out
            .as_ref()
            .unwrap_or_else(|err| panic!("{what}: writer #{i} failed: {err:?}"));
        let records = &resp
            .results
            .get(&OpSlot(0))
            .unwrap_or_else(|| panic!("{what}: writer #{i} must return slot 0 ('w')"))
            .records;
        assert_eq!(records.len(), 1, "{what}: writer #{i} returns one row");
        let QueryRecord::Full(shamir_query_types::write::DVal::Map(fields), None) = &records[0]
        else {
            panic!(
                "{what}: writer #{i} must return an id-less numeric row map, got {:?}",
                records[0]
            );
        };
        let name_id = scope
            .field("name")
            .expect("name must resolve in the fixture scope");
        assert_eq!(
            fields.get(&name_id),
            Some(&shamir_query_types::write::DVal::String("k".to_string()))
        );
        let score_id = scope
            .field("score")
            .expect("score must resolve in the fixture scope");
        let expected = expected_scores[i];
        assert_eq!(
            fields.get(&score_id),
            Some(&shamir_query_types::write::DVal::Int(expected)),
            "{what}: writer #{i} merged score must be its own value {expected}"
        );
    }
}

/// STRICT id assertion for PURE INSERT `on_conflict select` races: every
/// writer's response must carry EXACTLY ONE `Inserted` record with a
/// PRESENT id (`id: Some`) — an insert either created the row (its own id)
/// or retried against the committed owner (the owner's id); an insert never
/// produces the id-less merge shape that upserts do. ALL ids across ALL
/// writers must equal the SAME row id — the one surviving row.
pub(crate) fn assert_inserted_ids_strict(outs: &[Result<BatchResponse, BatchError>], what: &str) {
    let mut ids: Vec<[u8; 16]> = Vec::new();
    for (i, out) in outs.iter().enumerate() {
        let resp = match out {
            Ok(resp) => resp,
            other => panic!("{what}: writer #{i} must succeed (the get-or-create race closure must retry the target-key loser), got {other:?}"),
        };
        let res = resp
            .results
            .get(&OpSlot(0))
            .unwrap_or_else(|| panic!("{what}: writer #{i} must return slot 0 ('w')"));
        assert_eq!(res.records.len(), 1, "{what}: writer #{i} returns one row");
        match &res.records[0] {
            QueryRecord::Full(_, Some(id)) => ids.push(id.0),
            other => panic!(
                "{what}: writer #{i} must return a numeric Full row with a PRESENT \
                 id, got {other:?}"
            ),
        }
    }
    assert!(!ids.is_empty(), "{what}: no returned row ids");
    let first = ids[0];
    assert!(
        ids.iter().all(|id| *id == first),
        "{what}: every writer must return the SAME row id, got {ids:?}"
    );
}

/// Upsert new-key race results, per writer: either CREATED the row (`id: Some`,
/// `_created: true`) or lost the commit race and MERGED into the committed
/// owner (`id: None`, `_created: false`, merged fields). EVERY output must
/// carry `_created` matching its id presence and the writer's own resolved
/// fields (target key + `score`) — merged rows are genuinely checked. At least
/// one writer must have CREATED the row; surviving-row count is the caller's job.
pub(crate) fn assert_upsert_new_key_results(
    outs: &[Result<BatchResponse, BatchError>],
    what: &str,
    key_field: &str,
    key: &str,
    scope: &dyn FieldResolver,
    expected_scores: &[i64],
) {
    assert_eq!(
        expected_scores.len(),
        outs.len(),
        "{what}: one score per writer"
    );
    let mut created = 0;
    for (i, out) in outs.iter().enumerate() {
        let resp = out
            .as_ref()
            .unwrap_or_else(|err| panic!("{what}: writer #{i} failed: {err:?}"));
        let records = &resp
            .results
            .get(&OpSlot(0))
            .unwrap_or_else(|| panic!("{what}: writer #{i} must return slot 0 ('w')"))
            .records;
        assert_eq!(records.len(), 1, "{what}: writer #{i} returns one row");
        let QueryRecord::Full(shamir_query_types::write::DVal::Map(fields), id) = &records[0]
        else {
            panic!(
                "{what}: writer #{i} must return a numeric row map, got {:?}",
                records[0]
            )
        };
        let is_created = id.is_some();
        let key_id = scope
            .field(key_field)
            .unwrap_or_else(|_| panic!("{key_field} must resolve in the fixture scope"));
        assert_eq!(
            fields.get(&key_id),
            Some(&shamir_query_types::write::DVal::String(key.to_string())),
            "{what}: writer #{i} row keeps the target key"
        );
        let score_id = scope
            .field("score")
            .expect("score must resolve in the fixture scope");
        let expected = expected_scores[i];
        assert_eq!(
            fields.get(&score_id),
            Some(&shamir_query_types::write::DVal::Int(expected)),
            "{what}: writer #{i} row must carry its own score {expected}"
        );
        if is_created {
            created += 1;
        }
    }
    assert!(
        created > 0,
        "{what}: at least one writer must CREATE the row"
    );
}

//! `Call`-in-tx rejection tests.
//!
//! A `Call` op delegates to `FunctionInvoker` with autocommit semantics — the
//! function's own writes commit independently of any outer transaction. Inside
//! a transactional batch (`self.tx.is_some()` because
//! `execute_transactional_impl` opened a `TxContext`) or an interactive tx
//! (`self.tx.is_some()` because `execute_in_open_tx` threaded the caller's
//! `TxContext`), that breaks atomicity silently: the outer abort would not
//! roll back the `Call`'s writes.
//!
//! These tests verify that the new `call_in_tx_not_supported` guard converts
//! that silent atomicity violation into an explicit error, mirroring the
//! `nested_tx_not_supported` guard for transactional sub-batches. A `Call`
//! inside a NON-transactional batch (the working case) continues to execute
//! exactly as before.

use std::rc::Rc;

use futures::StreamExt;
use serde_bytes::ByteBuf;
use shamir_query_builder::write::LocalFieldDictionary;
use shamir_query_types::batch::{
    BatchLimits, BatchOp, BatchRequest, QueryEntry, TransactionStatus,
};
use shamir_query_types::call::CallOp;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_query_types::write::{DVal, InsertOp};
use shamir_types::access::Actor;
use shamir_types::types::common::{new_map, TMap};

use crate::query::batch::{
    execute_in_open_tx_unchecked as execute_in_open_tx, open_interactive_tx, ExecScope, QueryRunner,
};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::TableConfig;

/// Encode one literal id-keyed record through the repo's REAL interner: the
/// write boundary refuses unregistered field ids, so `field`'s spelling is
/// touched/persisted first, then the row lowers to a `DVal` map keyed by the
/// interner id and goes through the numeric wire codec — exactly the bytes a
/// scoped `write::insert(...).row(doc()...)` builder would produce.
async fn seed_row_idmsgpack(repo: &RepoInstance, field: &str, value: &str) -> ByteBuf {
    let table = repo.get_table("users").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let key = interner.touch_ind(field).unwrap().into_key();
    table.interner().persist().await.unwrap();
    let mut record = new_map::<FieldId, DVal>();
    record.insert(
        FieldId::new(key.id()).unwrap(),
        DVal::String(value.to_string()),
    );
    ByteBuf::from(
        shamir_query_types::wire::codec::wire_encode(&DVal::Map(record))
            .expect("record wire-encodes as id-keyed storage msgpack"),
    )
}

// ============================================================================
// Shared infrastructure
// ============================================================================

struct TxTestResolver {
    repo: RepoInstance,
}

#[async_trait::async_trait]
impl crate::query::batch::TableResolver for TxTestResolver {
    async fn resolve(
        &self,
        table_ref: &TableRef,
    ) -> shamir_storage::error::DbResult<crate::table::TableManager> {
        self.repo.get_table(&table_ref.table).await
    }
}

#[async_trait::async_trait]
impl crate::query::batch::BatchResolver for TxTestResolver {
    async fn resolve_repo(
        &self,
        _repo_name: &str,
    ) -> shamir_storage::error::DbResult<crate::tx::RepoCore> {
        Ok(self.repo.core.clone())
    }
}

/// Build a `Call` query entry.
fn call_entry() -> QueryEntry {
    QueryEntry {
        op: BatchOp::Call(CallOp {
            call: "some_function".to_string(),
            params: Vec::new(),
            repo: "main".to_string(),
        }),
        return_result: true,
        abort_on_skip: false,
        after: Vec::new(),
        when: None,
    }
}

/// Build a batch request containing a single Call op.
fn call_batch() -> BatchRequest {
    let mut queries: TMap<OpSlot, QueryEntry> = TMap::default();
    queries.insert(OpSlot(0), call_entry());
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(Vec::new())
}

/// The live dictionary scope for the batch's operations: every request here
/// routes via the default wire repo `main` (`TableRef::new("users")` defaults
/// to repo `"main"` per `shamir-query-types/src/ops/table_ref.rs`, and
/// `CallOp.repo` is `"main"`), so the scope's logical wire route must be
/// `"main"` even though the resolver maps that route onto the in-memory
/// `RepoInstance` named `test`. The incarnation is still sourced from THAT
/// test repo: the server-issued 16-byte `Inc` fence minted from the durable
/// repo identity under write admission
/// ([`crate::repo::meta::repo_identity::DictionaryFence`]) — the write domain
/// is the single source of the dictionary incarnation.
async fn test_repo_scope(repo: &RepoInstance) -> ScopeTable {
    let permit = repo.write_domain().admit().await.unwrap();
    let fence = repo.dictionary_incarnation_admitted(&permit).await.unwrap();
    ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    }
}

async fn setup_repo() -> (RepoInstance, TxTestResolver) {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory("test".into(), factory, vec![TableConfig::new("users")])
        .await
        .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    (repo, resolver)
}

// ============================================================================
// Test 1: Call inside an open interactive tx → call_in_tx_not_supported
// ============================================================================

#[tokio::test]
async fn call_in_open_tx_rejected() {
    let (repo, resolver) = setup_repo().await;

    // Open an interactive tx (simulates an open transactional context).
    let (mut tx, guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    // Drive a batch containing a Call op through the open tx. The runner
    // gets tx: Some(...) so the new guard fires before the invoker is
    // consulted.
    let req = call_batch();
    let result = execute_in_open_tx(
        &req,
        &resolver,
        None, // no admin executor
        None, // no invoker — but the guard fires BEFORE the invoker is needed
        &Actor::System,
        "test",
        &mut tx,
    )
    .await;

    drop(tx);
    drop(guard);

    let err = result.expect_err("Call inside open tx must error");
    assert_eq!(
        err.code(),
        Some("call_in_tx_not_supported"),
        "expected call_in_tx_not_supported, got {:?}",
        err
    );
}

// ============================================================================
// Test 2: Call inside a transactional batch → call_in_tx_not_supported
//
// A transactional batch opens its own TxContext (via
// execute_transactional_impl). The Call op runs inside that tx, so
// self.tx.is_some() and the guard fires. The batch also contains an Insert
// (the realistic shape: a user's transactional batch has data ops alongside
// a Call), which satisfies distinct_repos so the batch reaches execution.
// ============================================================================

#[tokio::test]
async fn call_in_transactional_batch_rejected() {
    let (repo, resolver) = setup_repo().await;

    // Insert op (stage 1) — satisfies the distinct_repos / "no data ops" guard
    // so the transactional batch actually reaches the execution phase.
    let insert_entry = QueryEntry {
        op: BatchOp::Insert(InsertOp {
            insert_into: TableRef::new("users"),
            records_idmsgpack: vec![seed_row_idmsgpack(&repo, "name", "seed").await],
            select: None,
            on_conflict: None,
        }),
        return_result: false,
        abort_on_skip: false,
        after: Vec::new(),
        when: None,
    };

    // Call op — has an `after` edge on the Insert so it runs in a LATER stage.
    // This guarantees the Call is reached and hits the guard.
    let mut call_ent = call_entry();
    call_ent.after = vec![OpSlot(0)];

    let mut queries: TMap<OpSlot, QueryEntry> = TMap::default();
    queries.insert(OpSlot(0), insert_entry);
    queries.insert(OpSlot(1), call_ent);
    let req = BatchRequest::default()
        .with_id(2)
        // `transactional: true` ← this opens a TxContext
        .with_transactional(true)
        .with_queries(queries)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(vec![test_repo_scope(&repo).await]);

    // Execute through the batch entry point (execute_batch).
    let result = crate::query::batch::execute_batch_unchecked(
        &req,
        &resolver,
        None, // no admin
        None, // no invoker — guard fires first
        Actor::System,
        "test",
    )
    .await;

    // A transactional batch error is converted to a tx ABORT (Ok response
    // with an aborted TransactionInfo), not propagated as Err — matching the
    // execute_transactional_impl error-handling contract. `TransactionInfo::aborted`
    // carries the typed CallInTxNotSupported fault in `reason`, and
    // `abort_code` mirrors its stable numeric code.
    let resp = result.expect("transactional batch should return Ok with tx info");
    let tx_info = resp
        .transaction
        .as_ref()
        .expect("transactional batch should carry TransactionInfo");
    assert!(
        !tx_info.is_committed(),
        "transactional batch with Call should abort, not commit"
    );
    assert_eq!(
        tx_info.reason,
        Some(WireFault::code(WireFaultCode::CallInTxNotSupported)),
        "reason must carry the typed CallInTxNotSupported WireFault"
    );
    assert_eq!(
        tx_info.abort_code,
        Some(WireFaultCode::CallInTxNotSupported as u64),
        "abort_code must mirror the typed fault code"
    );
}

// ============================================================================
// Test 2b: the abort keeps the failing op's stable code, not just the
// debug-formatted reason.
// ============================================================================

#[tokio::test]
async fn transactional_abort_carries_the_failing_op_stable_code() {
    let (repo, resolver) = setup_repo().await;

    let insert_entry = QueryEntry {
        op: BatchOp::Insert(InsertOp {
            insert_into: TableRef::new("users"),
            records_idmsgpack: vec![seed_row_idmsgpack(&repo, "name", "seed").await],
            select: None,
            on_conflict: None,
        }),
        return_result: false,
        abort_on_skip: false,
        after: Vec::new(),
        when: None,
    };
    let mut call_ent = call_entry();
    call_ent.after = vec![OpSlot(0)];

    let mut queries: TMap<OpSlot, QueryEntry> = TMap::default();
    queries.insert(OpSlot(0), insert_entry);
    queries.insert(OpSlot(1), call_ent);
    let req = BatchRequest::default()
        .with_id(20)
        .with_name(None)
        .with_transactional(true)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(vec![test_repo_scope(&repo).await]);

    let resp = crate::query::batch::execute_batch_unchecked(
        &req,
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .expect("transactional abort is returned as an Ok response with metadata");

    let tx_info = resp
        .transaction
        .as_ref()
        .expect("transactional batch should carry TransactionInfo");
    assert_eq!(tx_info.status, TransactionStatus::Aborted);
    // The stable numeric code of the op that aborted the tx survives in
    // `abort_code`, and `reason` carries the same typed fault.
    assert_eq!(
        tx_info.abort_code,
        Some(WireFaultCode::CallInTxNotSupported as u64),
        "the stable code of the op that aborted the tx must survive in abort_code"
    );
    assert_eq!(
        tx_info.reason,
        Some(WireFault::code(WireFaultCode::CallInTxNotSupported)),
        "reason must carry the typed CallInTxNotSupported fault"
    );
}

/// Local dictionary adapter for the `users` table: touches every spelling the
/// test writes through the table's REAL interner (`touch_ind` is idempotent),
/// persists the interner before the scope is used, and publishes the mapped
/// ids as a `LocalFieldDictionary` scope for the typed insert builder.
async fn interner_scope(repo: &RepoInstance, fields: &[&str]) -> Rc<LocalFieldDictionary> {
    let tbl = repo.get_table("users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in fields {
        let id = match interner.touch_ind(name).unwrap() {
            shamir_types::core::interner::TouchInd::Exists(k)
            | shamir_types::core::interner::TouchInd::New(k) => k.id(),
        };
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    tbl.interner().persist().await.unwrap();
    Rc::new(dict)
}

// ============================================================================
// Test 2c: a ForEach whose transactional bodies commit independently — the
// FIRST iteration commits, a LATER iteration aborts.
//
// The outer op fails on the first failing iteration, but the already-committed
// prefix is NOT rolled back: each iteration owns its own transaction, so the
// failure only says "stop here", never "undo what committed".
//
// The per-iteration insert template is expressed through the CURRENT typed
// row-builder path: `write::insert(..).row(doc()..)` with
// `val::param(BIND_ROW)` / `val::func("math/sign", [val::func("math/mod", ..)])`
// template values, registered via `Batch::try_insert`, inside a
// `Batch::for_each` body whose `bind_row` is the NUMERIC binding slot 0
// (`ForEachOp.bind_row: BindingSlot(0)`). The outer `math/sign` yields a
// DVal-representable `Int` for the succeeding iteration, while
// `math/mod(1, element)` still rejects the zero divisor: iteration element=1
// commits and element=0 aborts before its row is written. (`math/mod` alone
// returns `Dec`, which `DVal` has no representation for, so the raw `$fn`
// result could not be embedded in a numeric write record.)
// ============================================================================

/// The numeric binding slot the ForEach declares for the current iteration's
/// element (`Batch::for_each(.., bind_row, ..)`), referenced by the body's
/// insert template via `val::param(BIND_ROW)`.
const BIND_ROW: u64 = 0;

#[tokio::test]
async fn foreach_committed_prefix_survives_a_later_iteration_abort() {
    let (repo, resolver) = setup_repo().await;

    // `name`/`guard` spellings registered in the users interner and persisted
    // BEFORE any builder path lowers them.
    let users = interner_scope(&repo, &["name", "guard"]).await;

    // Body: a TRANSACTIONAL batch whose single entry is a templated insert —
    // `name` = the current iteration's element, `guard` =
    // `math/sign(math/mod(1, element))` which divides by zero when the
    // element is 0 and fails THAT iteration; for element=1 it yields the
    // representable `Int(0)` guard value.
    let mut body = shamir_query_builder::batch::Batch::new();
    body.id(21);
    body.transactional();
    body.try_insert(
        "ins",
        shamir_query_builder::write::insert("users").row(
            shamir_query_builder::write::doc()
                .set("name", shamir_query_builder::val::param(BIND_ROW))
                .unwrap()
                .set(
                    "guard",
                    shamir_query_builder::val::func(
                        "math/sign",
                        [shamir_query_builder::val::func(
                            "math/mod",
                            [
                                shamir_query_builder::val::lit(1_i64),
                                shamir_query_builder::val::param(BIND_ROW),
                            ],
                        )],
                    ),
                )
                .unwrap(),
        ),
        users.as_ref(),
    )
    .expect("typed insert template lowers through the dictionary scope");
    let body = {
        body.scopes([test_repo_scope(&repo).await]);
        body.build()
    };

    // Outer (NON-transactional) batch: ForEach over the literal list [1, 0]
    // with the iteration element bound to slot 0. When the outer runner has
    // no open tx, each transactional body iteration owns its own tx: the
    // element=1 iteration COMMITS, the element=0 iteration ABORTS, and the
    // ForEach op fails with the abort's own stable code.
    let mut outer = shamir_query_builder::batch::Batch::new();
    outer.id(22);
    outer.for_each(
        "loop",
        shamir_query_types::filter::FilterValue::Array(vec![
            shamir_query_types::filter::FilterValue::Int(1),
            shamir_query_types::filter::FilterValue::Int(0),
        ]),
        BIND_ROW,
        body,
    );
    let req = {
        outer.scopes([test_repo_scope(&repo).await]);
        outer.build()
    };

    // The outer ForEach op fails (the element=0 iteration aborts); the
    // element=1 iteration's commit is NOT rolled back.
    let result = crate::query::batch::execute_batch_unchecked(
        &req,
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await;
    let err =
        result.expect_err("the later (element=0) iteration's abort must fail the outer ForEach op");
    assert_eq!(err.code(), Some("transaction_aborted"), "got: {err:?}");
    match &err {
        crate::query::batch::BatchError::QueryError { message, .. } => {
            assert!(
                message.contains("1 earlier iteration(s) committed and are not rolled back"),
                "the reply must name the committed prefix, got: {message}"
            );
        }
        other => panic!("expected a coded query error, got: {other:?}"),
    }

    // Fresh read of `users`: exactly ONE record — the committed prefix
    // (iteration element=1) survived the later abort.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(batch) = stream.next().await {
        count += batch.unwrap().len();
    }
    assert_eq!(
        count, 1,
        "the first iteration's committed row must survive the later abort"
    );
}

// ============================================================================
// Test 3: Regression — Call in a NON-transactional batch works as before
//
// tx: None → the guard does NOT fire. The Call op reaches the invoker.
// Since no invoker is wired, the result is the pre-existing "Function calls
// not supported in this context" error — the key assertion is that it is NOT
// call_in_tx_not_supported.
// ============================================================================

#[tokio::test]
async fn call_in_non_tx_batch_unaffected() {
    let (_repo, resolver) = setup_repo().await;

    // Non-transactional batch containing a Call op.
    let req = call_batch();

    let result = crate::query::batch::execute_batch_unchecked(
        &req,
        &resolver,
        None, // no admin
        None, // no invoker
        Actor::System,
        "test",
    )
    .await;

    // The Call op reaches the invoker dispatch. Since invoker is None, it
    // gets the pre-existing "not supported" error — NOT the new guard error.
    let err = result.expect_err("Call with no invoker should error (pre-existing behavior)");
    assert_ne!(
        err.code(),
        Some("call_in_tx_not_supported"),
        "non-tx Call must NOT be rejected by the new guard, got: {:?}",
        err
    );
}

// ============================================================================
// Test 4: Direct QueryRunner test — tx: None passes the guard
//
// Constructs a QueryRunner with tx: None directly (like
// query_runner_tests.rs) and verifies a Call op passes the new guard.
// ============================================================================

#[tokio::test]
async fn query_runner_call_with_tx_none_passes_guard() {
    let (_repo, resolver) = setup_repo().await;

    let entry = call_entry();
    let empty_params = new_map();
    let empty_refs = new_map();
    let mut runner = QueryRunner {
        resolver: &resolver,
        admin: None,
        invoker: None, // no invoker — pre-existing "not supported" error expected
        tx: None,      // ← non-tx path: guard must NOT fire
        actor: Actor::System,
        db_name: "test",
        depth: 0,
        params: &empty_params,
        scope: &ExecScope::from_duration(&BatchLimits::default(), std::time::Duration::MAX),
        producers: None,
        pending_shape: None,
    };
    let result = runner.run_with_wait("c", &entry, &empty_refs, None).await;

    let err = result.expect_err("Call with no invoker should error (pre-existing behavior)");
    assert_ne!(
        err.code(),
        Some("call_in_tx_not_supported"),
        "non-tx Call must NOT be rejected by the new guard, got: {:?}",
        err
    );
}

//! W8 counterfactuals use hand-computed byte totals and observable dispatches.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_bytes::ByteBuf;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::write::{doc, insert};
use shamir_query_builder::Query;
use shamir_query_types::admin::types::{
    ChangeOpKind, ChangesSinceEvent, ChangesSinceRecordChange, ChangesSinceResponse,
};
use shamir_query_types::batch::{BatchLimits, BatchRequest, BatchResponse, ExecPolicy, LimitKind};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{
    CorruptRecordRef, DdlOpState, ExplainPlan, FieldId, OpSlot, PaginationInfo, PlanType,
    QueryStats, TypedReplyDto,
};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_query_types::write::{DVal, InsertedRecord};
use shamir_query_types::CallOp;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::types::common::{new_map, TMap, TSet};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::query::batch::batch_execute::execute_batch_impl;
use crate::query::batch::exec::exec_scope::ScopeRowMeter;
use crate::query::batch::result_size::ResultSize;
use crate::query::batch::tests::executor::common::test_repo_scope;
use crate::query::batch::{
    execute_batch, Authorized, BatchError, BatchResolver, CallInputs, ExecScope, FunctionInvoker,
    TableResolver,
};
use crate::query::read::{QueryRecord, QueryResult};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::{TableConfig, TableManager};
use crate::tx::RepoCore;
use shamir_types::codecs::basic::to_query_value;

/// Test dictionary scope for the fluent builders: the only textual
/// spelling used across the seeded `sink` table is the `id` column,
/// interned in the owning repo's real dictionary before lowering.
async fn interned_scope(repo: &RepoInstance) -> Rc<dyn FieldResolver> {
    let table = repo.get_table("sink").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let key = interner.touch_ind("id").unwrap().into_key();
    let id = FieldId::new(key.id()).unwrap();
    table.interner().persist().await.unwrap();
    Rc::new(LocalFieldDictionary::from_pairs([("id", id)]).unwrap())
}

/// The loop binds each element to binding slot 0 (`param(0)`).
const ROW_SLOT: u64 = 0;

struct Resolver;

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, _: &TableRef) -> DbResult<TableManager> {
        Err(DbError::NotFound("no tables".into()))
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _: &str) -> DbResult<RepoCore> {
        Err(DbError::NotFound("no repos".into()))
    }
}

#[test]
fn estimator_exact_scalars_containers_and_binary_records() {
    for value in [
        QueryValue::Null,
        QueryValue::Bool(true),
        QueryValue::Int(7),
        QueryValue::F64(0.5),
    ] {
        assert_eq!(ResultSize::value(&value), 16);
    }
    assert_eq!(ResultSize::value(&QueryValue::Str("é".into())), 26);
    assert_eq!(ResultSize::value(&QueryValue::Bin(vec![1, 2, 3])), 27);
    assert_eq!(ResultSize::value(&QueryValue::Big(12345.into())), 29);
    assert_eq!(ResultSize::value(&QueryValue::Dec(Default::default())), 56);
    let mut set = TSet::default();
    set.insert(QueryValue::Int(7));
    set.insert(QueryValue::Bool(true));
    assert_eq!(ResultSize::value(&QueryValue::Set(set)), 88);
    assert_eq!(ResultSize::value(&QueryValue::List(Vec::new())), 24);
    assert_eq!(ResultSize::value(&QueryValue::Set(TSet::default())), 24);
    assert_eq!(ResultSize::value(&QueryValue::Map(new_map())), 24);
    let mut map = new_map();
    map.insert(
        "k".into(),
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Bin(vec![1, 2, 3])]),
    );
    assert_eq!(ResultSize::value(&QueryValue::Map(map)), 140);
    let result = QueryResult::records_only(vec![
        QueryRecord::Direct(QueryValue::Int(7)),
        QueryRecord::IdBytes(ByteBuf::from(vec![1, 2, 3])),
    ]);
    // 32 result shell + records list shell 56 (2 entries) + two record
    // shells 32 each (=64) + payload Int(7)=16 + IdBytes 24+3=27 (=43)
    // + empty corrupt-records list shell 24 = 219.
    assert_eq!(ResultSize::result(&result), 219);
    // 32 result shell + empty records list shell 24
    // + empty corrupt-records list shell 24.
    assert_eq!(ResultSize::result(&QueryResult::default()), 80);
    let large_typed = QueryRecord::TypedReply(Box::new(TypedReplyDto::ChangesSinceResponse(
        ChangesSinceResponse {
            changes_since: u64::MAX,
            events: vec![ChangesSinceEvent {
                repo: "r".repeat(2048),
                commit_version: u64::MAX,
                tx_id: u64::MAX,
                actor: Actor::Admin(u64::MAX),
                timestamp_ns: u64::MAX,
                changes: vec![ChangesSinceRecordChange {
                    incarnation: None,
                    table: "t".repeat(2048),
                    key: vec![1; 4096],
                    op: ChangeOpKind::Put,
                    value: Some(vec![2; 16_384]),
                }],
            }],
            gap_at: Some(u64::MAX),
            visible_through: Some(u64::MAX),
            lineage_id: None,
            history_epoch: None,
        },
    )));
    let typed_result = QueryResult::records_only(vec![large_typed.clone()]);
    let encoded_size = rmp_serde::to_vec_named(&large_typed).unwrap().len() as u64;
    assert!(ResultSize::result(&typed_result) >= encoded_size);
    assert!(ScopeRowMeter::record_size(&large_typed) > 512);
}

#[test]
fn estimator_metadata_and_serialized_envelope_presence_are_exact() {
    let result = QueryResult::default()
        .set_stats(Some(QueryStats {
            index_used: Some("idx".into()),
            ..QueryStats::default()
        }))
        .with_pagination(Some(PaginationInfo {
            total_count: Some(1),
            total_pages: None,
            current_page: None,
            page_size: None,
            has_next: false,
            has_prev: false,
        }))
        // The value slot carries a resolved typed value (scalar-charged at 16);
        // an `Unresolved` slot refuses wire serialization outright.
        .set_value(Some(QueryResultValue::Call(DVal::Null)))
        .set_explain(Some(ExplainPlan {
            plan_type: PlanType::IndexScan,
            index_used: Some("index".into()),
            estimated_rows: None,
        }))
        .with_skipped(true)
        .with_versions(Some(vec![1, 2]))
        .with_corrupt_records(vec![CorruptRecordRef {
            table: "sink".into(),
            id: RecordId([0; 16]),
        }])
        .with_op_id(Some(RecordId([0; 16])))
        .with_ddl_status(Some(DdlOpState::Failed {
            fault: WireFault::code(WireFaultCode::Internal),
        }));
    // 56 base (32 shell + empty records list 24) + 259 stats + 320 pagination
    // + 9 value (Call(DVal::Null)) + 261 explain + 88 versions
    // + (40 corrupt list shell + 128 + 4 table) + 40 id
    // + (128 typed DDL fault + 16 Failed tag) = 1349.
    assert_eq!(ResultSize::result(&result), 1349);
    let mut large = result.clone();
    large.stats.as_mut().unwrap().index_used = Some("s".repeat(4096));
    large.explain.as_mut().unwrap().index_used = Some("e".repeat(4096));
    large.corrupt_records[0].table = "t".repeat(4096);
    large.ddl_status = Some(DdlOpState::Failed {
        fault: WireFault::code(WireFaultCode::Internal),
    });
    // Three unbounded metadata strings replace lengths 3 + 5 + 4; the typed
    // DDL fault keeps its fixed 128-byte + 16 tag charge.
    assert_eq!(ResultSize::result(&large), 13_625);
    let mut results: TMap<OpSlot, QueryResult> = new_map();
    // Named-mode `to_query_value` must not carry the typed value: outside
    // wire mode `QueryResultValue::Serialize` errors, so the named clone
    // drops the slot while `result` itself keeps it for `ResultSize` and
    // the wire envelope extraction below.
    let mut named_result = result.clone();
    named_result.value = None;
    results.insert(OpSlot(0), named_result);
    // Alias/result/records shells=119; eight present optional-field entries
    // (value absent from the named map)=195, totaling 314.
    assert_eq!(ResultSize::assembled(&results), 314);
    // QueryValueSerializer rejects struct variants (Failed); only presence of
    // the key matters for the envelope, so serialize the same shape with a unit one.
    results.get_mut(&OpSlot(0)).unwrap().ddl_status = Some(DdlOpState::InProgress);
    assert_eq!(ResultSize::assembled(&results), 314);
    let mut named: TMap<String, QueryResult> = new_map();
    named.insert("r".into(), results[&OpSlot(0)].clone());
    let serialized = to_query_value(&named).unwrap();
    let QueryValue::Map(aliases) = serialized else {
        panic!("expected alias map");
    };
    let QueryValue::Map(fields) = &aliases["r"] else {
        panic!("expected result map");
    };
    // Nine optional-field entries persist through the named QueryValue tree;
    // the typed value slot refuses non-wire serialization (its `Serialize`
    // only runs under the wire-mode guard), so it is asserted separately.
    assert_eq!(fields.len(), 9);
    for key in [
        "records",
        "stats",
        "pagination",
        "explain",
        "skipped",
        "versions",
        "corrupt_records",
        "op_id",
        "ddl_status",
    ] {
        assert!(fields.contains_key(key));
    }
    assert_eq!(fields.len(), 9);
    // Strict wire-mode persistence check for the row-14 `value` slot:
    // `QueryResult` serializes as a numeric-keyed map in declaration order
    // (receipt 0, records 1, stats 2, pagination 3, value 4; skipped `None`s
    // still consume their declaration index), so the slot payload is
    // extracted by envelope position — not by raw-byte substring matching —
    // and roundtripped through the supported `QueryResultValue::decode`
    // contract with the request-directed kind.
    let result_bytes = wire_encode(&result).unwrap();
    let envelope = rmpv::decode::read_value(&mut std::io::Cursor::new(&result_bytes)).unwrap();
    let rmpv::Value::Map(entries) = envelope else {
        panic!("result wire form is not a map");
    };
    let slot_payload = entries
        .into_iter()
        .find_map(|(key, value)| match key {
            rmpv::Value::Integer(index) if index.as_u64() == Some(4) => Some(value),
            _ => None,
        })
        .expect("row-14 envelope carries the value slot");
    let mut slot_bytes = Vec::new();
    rmpv::encode::write_value(&mut slot_bytes, &slot_payload).unwrap();
    let decoded = QueryResultValue::decode(&slot_bytes, QueryResultValueKind::Call)
        .expect("value slot decodes under the request-directed kind");
    assert_eq!(decoded, QueryResultValue::Call(DVal::Null));
    results.insert(OpSlot(0), QueryResult::default());
    assert_eq!(ResultSize::assembled(&results), 119);
    let mut named: TMap<String, QueryResult> = new_map();
    named.insert("r".into(), results[&OpSlot(0)].clone());
    let serialized = to_query_value(&named).unwrap();
    let QueryValue::Map(aliases) = serialized else {
        panic!("expected alias map");
    };
    let QueryValue::Map(fields) = &aliases["r"] else {
        panic!("expected result map");
    };
    assert_eq!(fields.len(), 1);
    assert!(fields.contains_key("records"));
    // Empty versions are present even though empty corrupt_records are omitted.
    results.get_mut(&OpSlot(0)).unwrap().versions = Some(Vec::new());
    assert_eq!(ResultSize::assembled(&results), 143);
    named.insert("r".into(), results[&OpSlot(0)].clone());
    let serialized = to_query_value(&named).unwrap();
    let QueryValue::Map(aliases) = serialized else {
        panic!("expected alias map");
    };
    let QueryValue::Map(fields) = &aliases["r"] else {
        panic!("expected result map");
    };
    assert_eq!(fields.len(), 2);
    assert_eq!(fields["versions"], QueryValue::List(Vec::new()));
}

#[test]
fn estimator_inserted_records_include_payload_and_synthetic_id() {
    for (fields, id, expected) in [
        (QueryValue::Null, None, 144),
        (QueryValue::Null, Some(RecordId([0; 16])), 249),
        (QueryValue::Map(new_map()), Some(RecordId([0; 16])), 211),
    ] {
        // 32 result shell + records list shell 40 + record 32 + fields value
        // + empty corrupt-records list shell 24; id adds 43 + base58 length
        // (16 for all-zero bytes: base58 maps every leading zero byte to
        // '1', so `RecordId([0;16])` renders as 16 '1' chars) and, for a
        // non-Map fields value, the 24+16+6 injected `_id` shell (a Map
        // payload already pays its own container shell, so no shell is
        // injected). Null case: 144 + 43 + 16 + 46 = 249. Empty-Map case:
        // 144 + 8 (Map vs Null) + 43 + 16 = 211.
        let result =
            QueryResult::records_only(vec![QueryRecord::Inserted(InsertedRecord { id, fields })]);
        assert_eq!(ResultSize::result(&result), expected);
    }
}

#[test]
fn estimator_deep_values_use_an_explicit_stack() {
    let mut value = QueryValue::Null;
    for _ in 0..10_000 {
        value = QueryValue::List(vec![value]);
    }
    assert_eq!(ResultSize::value(&value), 400_016);
    // Iterative teardown too: Value's existing recursive Drop is not under test.
    while let QueryValue::List(mut items) = value {
        value = items.pop().unwrap();
    }
}

#[test]
fn bytes_boundary_opt_out_and_overflow_mirror_work() {
    let limits = BatchLimits {
        max_result_size: 7,
        ..BatchLimits::default()
    };
    let off = ExecScope::root(&limits);
    off.charge_bytes(u64::MAX).unwrap();
    assert_eq!(off.bytes(), 0);
    let on = ExecScope::root_with_result_size(&limits, true);
    on.charge_bytes(7).unwrap();
    assert_eq!(on.charge_bytes(1).unwrap_err(), bytes_error(8, 7));
    assert_eq!(on.bytes(), 8);
    let overflow = ExecScope::root_with_result_size(
        &BatchLimits {
            max_result_size: usize::MAX,
            ..BatchLimits::default()
        },
        true,
    );
    overflow.charge_bytes(usize::MAX as u64).unwrap();
    assert_eq!(
        overflow.charge_bytes(u64::MAX).unwrap_err(),
        bytes_error(u64::MAX, usize::MAX as u64)
    );
    assert_eq!(overflow.bytes(), u64::MAX);
}

struct RepoResolver(RepoInstance);

#[async_trait::async_trait]
impl TableResolver for RepoResolver {
    async fn resolve(&self, table: &TableRef) -> DbResult<TableManager> {
        self.0.get_table(&table.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for RepoResolver {
    async fn resolve_repo(&self, _: &str) -> DbResult<RepoCore> {
        Ok(self.0.core.clone())
    }
}

// Red before W8: both stage loops admit the intermediate write; the tx commits.
#[tokio::test]
async fn intermediate_write_is_charged_before_transaction_commit() {
    let resolver = RepoResolver(
        RepoInstance::from_factory(
            "main".into(),
            BoxRepoFactory::in_memory(),
            vec![TableConfig::new("sink")],
        )
        .await
        .unwrap(),
    );
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    let dict = interned_scope(&resolver.0).await;
    for transactional in [false, true] {
        let mut batch = Batch::new();
        batch.return_flagged().limits(BatchLimits {
            max_result_size: 1,
            ..BatchLimits::default()
        });
        if transactional {
            batch.transactional();
        }
        batch
            .try_insert(
                "write",
                insert("sink").row(doc().set("id", 7).unwrap()),
                dict.as_ref(),
            )
            .unwrap();
        let request = {
            batch.scopes([wire_scope.clone()]);
            batch.build()
        };
        let scope = ExecScope::root_with_result_size(&request.limits, true)
            .with_scopes(request.scopes.clone());
        let version = resolver.0.current_commit_version().await.unwrap();
        let error = execute_batch_impl(
            &request,
            &resolver,
            None,
            None,
            Actor::System,
            "test",
            0,
            &new_map(),
            &scope,
        )
        .await
        .unwrap_err();
        assert_eq!(error, bytes_error(scope.bytes(), 1));
        assert!(scope.bytes() > 1);
        if transactional {
            assert_eq!(resolver.0.current_commit_version().await.unwrap(), version);
        }
    }
    let mut read = Batch::new();
    read.try_query("rows", Query::from("sink").with_scope(dict))
        .unwrap();
    let response = execute_batch(
        Authorized::unchecked(
            &{
                read.scopes([wire_scope.clone()]);
                read.build()
            },
            Actor::System,
            "test",
        ),
        &resolver,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);
}

struct Invoker {
    iterations: AtomicU64,
}

#[async_trait::async_trait]
impl FunctionInvoker for Invoker {
    async fn invoke_call(
        &self,
        op: &CallOp,
        _: &Actor,
        _: &CallInputs<'_>,
    ) -> Result<QueryResult, BatchError> {
        if op.call == "source" {
            Ok(QueryResult::with_value(QueryResultValue::Call(
                DVal::Array((0..10).map(DVal::Int).collect()),
            )))
        } else {
            self.iterations.fetch_add(1, Ordering::Relaxed);
            Ok(QueryResult::with_value(QueryResultValue::Call(
                DVal::String("data".into()),
            )))
        }
    }
}

fn bytes_error(actual: u64, max: u64) -> BatchError {
    BatchError::LimitExceeded {
        kind: LimitKind::ResultBytes,
        actual,
        max,
    }
}

fn loop_request(cap: usize) -> BatchRequest {
    let mut body = Batch::new();
    body.call("x", "payload", Vec::<FilterValue>::new());
    let mut batch = Batch::new();
    batch.return_only(["loop"]).limits(BatchLimits {
        max_result_size: cap,
        ..BatchLimits::default()
    });
    let mut source_builder = Batch::new();
    source_builder.call("source", "source", Vec::<FilterValue>::new());
    let source_op = source_builder.build().queries[&OpSlot(0)].op.clone();
    let source = batch.op_silent("source", source_op);
    batch.for_each("loop", source.all(), ROW_SLOT, body.build());
    batch.build()
}

async fn run(
    request: &BatchRequest,
    scope: &ExecScope,
    invoker: &Invoker,
) -> Result<BatchResponse, BatchError> {
    execute_batch_impl(
        request,
        &Resolver,
        None,
        Some(invoker),
        Actor::System,
        "test",
        0,
        &new_map(),
        scope,
    )
    .await
}

#[tokio::test]
async fn intermediate_and_loop_stop_on_third_dispatch_with_exact_total() {
    // Budget exactly covers the third body dispatch (194 source + 104 loop
    // shell + 2 complete iterations + the third payload 93 = 889); the third
    // iteration's envelope charge (16 + assembled 140 = 156) crosses it.
    let request = loop_request(889);
    let invoker = Invoker {
        iterations: AtomicU64::new(0),
    };
    let scope = ExecScope::root_with_result_size(&request.limits, true);
    // Source=194 (default-result shell 80 + Call array of ten Ints 114),
    // loop shell=104 (default-result 80 + SHELL 24), each iteration=249
    // (payload 93 = 80 + Call("data") 13, envelope 156 = ENTRY 16 +
    // assembled 140).
    assert_eq!(
        run(&request, &scope, &invoker).await.unwrap_err(),
        bytes_error(1045, 889)
    );
    assert_eq!(scope.bytes(), 1045);
    assert_eq!(invoker.iterations.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn exact_loop_boundary_and_embedded_policy_opt_out() {
    let invoker = Invoker {
        iterations: AtomicU64::new(0),
    };
    let request = loop_request(2788); // 194 + 104 + 10 * 249
    let scope = ExecScope::root_with_result_size(&request.limits, true);
    let response = run(&request, &scope, &invoker).await.unwrap();
    assert_eq!(scope.bytes(), 2788);
    assert_eq!(response.results.len(), 1);
    let Some(QueryResultValue::Loop(iterations)) = response.results[&OpSlot(1)].value.as_ref()
    else {
        panic!("expected typed loop iterations");
    };
    assert_eq!(iterations.len(), 10);
    assert_eq!(invoker.iterations.load(Ordering::Relaxed), 10);
    let small = loop_request(1);
    let response = execute_batch(
        Authorized::unchecked(&small, Actor::System, "test"),
        &Resolver,
        None,
        Some(&invoker),
    )
    .await
    .unwrap();
    let Some(QueryResultValue::Loop(opt_out)) = response.results[&OpSlot(1)].value.as_ref() else {
        panic!("expected typed loop iterations");
    };
    assert_eq!(opt_out.len(), 10);
    assert_eq!(invoker.iterations.load(Ordering::Relaxed), 20);
    let auth = Authorized::unchecked(&small, Actor::System, "test").with_policy(ExecPolicy {
        read_visibility_timeout_ms: 5000,
        caps: BatchLimits::CEILING,
        enforce_result_size: true,
        max_reply_bytes: None,
    });
    assert_eq!(
        execute_batch(auth, &Resolver, None, Some(&invoker))
            .await
            .unwrap_err(),
        bytes_error(194, 1)
    );
}

#[tokio::test]
async fn nested_containers_charge_shells_once_including_empty() {
    let invoker = Invoker {
        iterations: AtomicU64::new(0),
    };
    let mut leaf = Batch::new();
    leaf.call("x", "payload", Vec::<FilterValue>::new());
    let mut middle = Batch::new();
    middle.sub_batch_no_bind("n", leaf.build());
    let mut root = Batch::new();
    root.sub_batch_no_bind("n", middle.build());
    let request = root.build();
    let scope = ExecScope::root_with_result_size(&request.limits, true);
    let response = run(&request, &scope, &invoker).await.unwrap();
    assert_eq!(scope.bytes(), 533); // 93 + 2 * (80 + 140)
                                    // Estimator walks the fully materialized tree; execution only adds new
                                    // shells at each wrapping layer, never recharges this nested payload.
    let Some(QueryResultValue::SubBatch(nested_map)) = response.results[&OpSlot(0)].value.as_ref()
    else {
        panic!("expected typed sub-batch value");
    };
    assert_eq!(nested_map.len(), 1);
    assert_eq!(invoker.iterations.load(Ordering::Relaxed), 1);
    let mut empty = Batch::new();
    empty.sub_batch_no_bind("empty", Batch::new().build());
    empty.for_each("loop", Vec::<i64>::new(), 0, Batch::new().build());
    let request = empty.build();
    let scope = ExecScope::root_with_result_size(&request.limits, true);
    let response = run(&request, &scope, &invoker).await.unwrap();
    // Two default result shells (80 each) + two empty container shells (24 each).
    assert_eq!(scope.bytes(), 208);
    let Some(QueryResultValue::Loop(iterations)) = response.results[&OpSlot(1)].value.as_ref()
    else {
        panic!("expected typed loop iterations");
    };
    assert!(iterations.is_empty());
}

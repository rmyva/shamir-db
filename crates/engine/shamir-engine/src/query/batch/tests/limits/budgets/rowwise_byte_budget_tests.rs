//! W10: hand-derived totals, real table sinks, no timing oracle.

use std::rc::Rc;

use futures::StreamExt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::select;
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::write::{doc, insert};
use shamir_query_builder::Query;
use shamir_query_types::batch::{BatchLimits, BatchRequest, BatchResponse, LimitKind};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbResult;
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::query::batch::batch_execute::execute_batch_impl;
use crate::query::batch::exec::exec_scope::ScopeRowMeter;
use crate::query::batch::tests::executor::common::test_repo_scope;
use crate::query::batch::{BatchError, BatchResolver, ExecScope, TableResolver};
use crate::query::read::{QueryRecord, QueryResult};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::{TableConfig, TableManager};
use crate::tx::RepoCore;

/// Test dictionary scope for the fluent builders: the only textual
/// spelling used across the seeded `rows` table is the `pad` column.
/// The ID is the real interner ID from the owning `rows` table, so the
/// storage layer accepts seed writes lowered against this scope.
async fn interned_scope(resolver: &Resolver) -> Rc<dyn FieldResolver> {
    let table = resolver.0.get_table("rows").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let key = interner.touch_ind("pad").unwrap().into_key();
    let id = FieldId::new(key.id()).unwrap();
    table.interner().persist().await.unwrap();
    Rc::new(LocalFieldDictionary::from_pairs([("pad", id)]).unwrap())
}

/// The real interner ID of the `pad` column, for id-keyed row decoding.
async fn pad_field_id(resolver: &Resolver) -> FieldId {
    let table = resolver.0.get_table("rows").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let key = interner.touch_ind("pad").unwrap().into_key();
    let id = FieldId::new(key.id()).unwrap();
    table.interner().persist().await.unwrap();
    id
}

/// Decode the `pad` string cell of one in-process row, addressed by the
/// fixture's `FieldId`. The numeric read arm emits ID-native
/// [`QueryRecord::Full`] rows (design §14: tag-22 payload = a `FieldId`-keyed
/// `DVal` map plus the record id), so the cell is looked up by its published
/// `FieldId` rather than by decoding a raw storage map.
fn pad_cell(record: &QueryRecord, id: FieldId) -> String {
    let QueryRecord::Full(DVal::Map(fields), _) = record else {
        panic!("expected ID-keyed Full row, got {record:?}");
    };
    match fields.get(&id) {
        Some(DVal::String(text)) => text.clone(),
        other => panic!("stored row must carry the numeric pad cell, got {other:?}"),
    }
}

/// The loop binds each element to binding slot 0 (`param(0)`).
const ROW_SLOT: u64 = 0;

struct Resolver(RepoInstance);

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table: &TableRef) -> DbResult<TableManager> {
        self.0.get_table(&table.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _: &str) -> DbResult<RepoCore> {
        Ok(self.0.core.clone())
    }
}

async fn run(
    request: &BatchRequest,
    resolver: &Resolver,
    scope: &ExecScope,
) -> Result<BatchResponse, BatchError> {
    execute_batch_impl(
        request,
        resolver,
        None,
        None,
        Actor::System,
        "test",
        0,
        &new_map(),
        scope,
    )
    .await
}

async fn setup() -> Resolver {
    let resolver = Resolver(
        RepoInstance::from_factory(
            "main".into(),
            BoxRepoFactory::in_memory(),
            vec![TableConfig::new("rows")],
        )
        .await
        .unwrap(),
    );
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    let scope = interned_scope(&resolver).await;
    let mut seed = Batch::new();
    seed.try_insert(
        "seed",
        insert("rows").row(doc().set("pad", "x".repeat(10_240)).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let request = {
        seed.scopes([wire_scope.clone()]);
        seed.build()
    };
    let scope = ExecScope::root(&request.limits).with_scopes(request.scopes.clone());
    run(&request, &resolver, &scope).await.unwrap();
    resolver
}

async fn add_second_row(resolver: &Resolver) {
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    let scope = interned_scope(resolver).await;
    let mut seed = Batch::new();
    seed.try_insert(
        "second",
        insert("rows").row(doc().set("pad", "y".repeat(10_240)).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let request = {
        seed.scopes([wire_scope.clone()]);
        seed.build()
    };
    let scope = ExecScope::root(&request.limits).with_scopes(request.scopes.clone());
    run(&request, resolver, &scope).await.unwrap();
}

fn request(
    query: Query,
    cap: usize,
    scope: &Rc<dyn FieldResolver>,
    wire_scope: ScopeTable,
) -> BatchRequest {
    let mut batch = Batch::new();
    batch.limits(BatchLimits {
        max_result_size: cap,
        ..BatchLimits::default()
    });
    batch
        .try_query("r", query.with_scope(scope.clone()))
        .unwrap();
    batch.scopes([wire_scope]);
    batch.build()
}

// Red before W10: both huge rows are accumulated before insertion charges
// the entire result, rather than stopping at the first row. The read arm
// emits ID-native tag-22 `Full` rows (design §14/§C), so `ScopeRowMeter`
// charges the `ResultSize` estimate for one `Full` record (`48 +
// dval_bytes(map) + record_id_bytes`) on the streaming/counting sinks; the
// ORDER BY sink meters its in-flight name-keyed `Direct` projection during
// the collecting scan. Each sink stops at the FIRST row's charge. The typed
// failure must survive DbError::Io.
#[tokio::test]
async fn three_sinks_stop_at_first_row_and_opt_out_is_unchanged() {
    let resolver = setup().await;
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    add_second_row(&resolver).await;
    let dict = interned_scope(&resolver).await;
    let pad = pad_field_id(&resolver).await;
    // Both fixture rows fit one raw batch (batch_size 16 >= 2), the same
    // batching grouped_raw_input asserts below.
    let table = resolver.0.get_table("rows").await.unwrap();
    let stream = table.list_stream(16);
    futures::pin_mut!(stream);
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first.len(), 2);
    let id_len = first[0].0.to_string().len() as u64;
    // `ResultSize` estimate for the first tag-22 `Full` row:
    //   48 (result envelope on top of record: 32 shell + 40 sequence(1) +
    //   32 record + 24 corrupt-list shell - 80 credited) is split as the
    //   record_size formula below:
    //   dval_bytes(Map) = Map shell 24 + one entry 16 + String 9 + 10_240 =
    //   10_289; record_id_bytes = 43 + base58 id text length.
    let full_row_charge = 48u64 + (24 + 16 + 9 + 10_240) + (43 + id_len);
    // The collecting (ORDER BY) scan still meters its name-keyed `Direct`
    // projection through `ValueBytes::row_bytes`: row shell 48 + Map shell
    // 24 + one entry 16 + key "pad" length 3 + String 24 + 10_240 = 10_355.
    let collecting_row_charge = 48u64 + (24 + 16) + 3 + (24 + 10_240);
    for (query, stop_charge) in [
        (Query::from("rows"), full_row_charge),
        (
            Query::from("rows")
                .with_scope(dict.clone())
                .order_by_asc("pad"),
            collecting_row_charge,
        ),
        (Query::from("rows").count_total(true), full_row_charge),
    ] {
        let request = request(query, 1024, &dict, wire_scope.clone());
        let scope = ExecScope::root_with_result_size(&request.limits, true)
            .with_scopes(request.scopes.clone());
        assert_eq!(
            run(&request, &resolver, &scope).await.unwrap_err(),
            BatchError::LimitExceeded {
                kind: LimitKind::ResultBytes,
                actual: stop_charge,
                max: 1024,
            },
        );
        assert_eq!(scope.bytes(), stop_charge);
        let off = ExecScope::root(&request.limits).with_scopes(request.scopes.clone());
        let response = run(&request, &resolver, &off).await.unwrap();
        let records = &response.results[&OpSlot(0)].records;
        assert_eq!(records.len(), 2);
        // Compare complete rows without depending on scan order: decode the
        // ID-keyed `pad` cell addressed by the fixture's FieldId.
        let mut payloads = Vec::new();
        for record in records {
            payloads.push(pad_cell(record, pad));
        }
        payloads.sort_unstable();
        assert_eq!(payloads, vec!["x".repeat(10_240), "y".repeat(10_240)]);
        assert_eq!(off.bytes(), 0);
    }
}

#[tokio::test]
async fn select_nested_batch_and_foreach_have_exact_composed_totals() {
    let resolver = setup().await;
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    let dict = interned_scope(&resolver).await;
    let pad = pad_field_id(&resolver).await;
    let plain = request(Query::from("rows"), 100_000, &dict, wire_scope.clone());
    let mut nested = Batch::new();
    nested.sub_batch_no_bind("n", plain.clone());
    let mut body = Batch::new();
    body.try_query("r", Query::from("rows").with_scope(dict.clone()))
        .unwrap();
    let mut loop_batch = Batch::new();
    let source = loop_batch
        .try_query("source", Query::from("rows").with_scope(dict.clone()))
        .unwrap();
    // A Read's all() is not a list; column("pad") resolves one item per row.
    loop_batch.for_each(
        "loop",
        source
            .column(dict.as_ref(), [NavStepInput::Key("pad".into())])
            .unwrap(),
        ROW_SLOT,
        {
            body.scopes([wire_scope.clone()]);
            body.build()
        },
    );
    // The read arm emits ID-native tag-22 `Full` rows (design §14/§C): a
    // `FieldId`-keyed `DVal` map plus the record id. One SELECT read finishes
    // at: 32 result shell + sequence(1) 40 + record 32 + `dval_bytes(Map)` +
    // `record_id_bytes` + empty corrupt-records list shell 24 + stats 256.
    // `dval_bytes` is `result_size.rs`'s materialization walk: Map shell 24 +
    // one entry 16 + String 9 + 10_240 = 10_289; `record_id_bytes` is
    // 43 + base58 id text length. The scan charge (48 + dval + id bytes) is
    // credited back in full.
    // ROOT Read/Batch/ForEach results are NOT charged at insertion
    // (executor.rs skips Read/Batch/ForEach there); assembled/default-base
    // charges happen only inside the container arms:
    //   plain SELECT scope total  = select_finish
    //   nested                    = select_finish + (base 80 + assembled 156)
    //   loop                      = 2 * select_finish + (loop shell 104)
    //                               + (iteration envelope 16 + assembled 156)
    let table = resolver.0.get_table("rows").await.unwrap();
    let stream = table.list_stream(16);
    futures::pin_mut!(stream);
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first.len(), 1, "setup() seeds one row");
    let id_len = first[0].0.to_string().len() as u64;
    let select_finish = 32u64 + 40 + 32 + (24 + 16 + 9 + 10_240) + (43 + id_len) + 24 + 256;
    let plain_total = select_finish;
    let nested_total = select_finish + 80 + 156;
    let loop_total = 2 * select_finish + 104 + 16 + 156;
    let loop_request = {
        loop_batch.scopes([wire_scope.clone()]);
        loop_batch.build()
    };
    let nested_request = {
        nested.scopes([wire_scope.clone()]);
        nested.build()
    };
    for (request, alias, slot, expected) in [
        (plain, "r", OpSlot(0), plain_total),
        (nested_request, "n", OpSlot(0), nested_total),
        (loop_request, "loop", OpSlot(1), loop_total),
    ] {
        let scope = ExecScope::root_with_result_size(&request.limits, true)
            .with_scopes(request.scopes.clone());
        let response = run(&request, &resolver, &scope).await.unwrap();
        let result = &response.results[&slot];
        if alias == "loop" {
            assert_eq!(response.results[&OpSlot(0)].records.len(), 1);
            let Some(QueryResultValue::Loop(iterations)) = &result.value else {
                panic!("expected typed loop iterations, got {result:?}");
            };
            assert_eq!(iterations.len(), 1, "one iteration per source row");
            let body_result = iterations[0]
                .get(&OpSlot(0))
                .expect("body SELECT result by slot");
            assert_eq!(body_result.records.len(), 1);
            assert_eq!(
                pad_cell(&body_result.records[0], pad),
                "x".repeat(10_240),
                "the body row must carry the numeric pad cell",
            );
        }
        assert_eq!(scope.bytes(), expected);
    }
}

// A group pays 56 + its key, once, and receives no output credit.
#[tokio::test]
async fn a_group_stops_the_scan_when_its_key_passes_the_budget() {
    let resolver = setup().await;
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    add_second_row(&resolver).await;
    let dict = interned_scope(&resolver).await;
    // 56 + key "pad" length 3 + its value: String 24 + 10_240.
    let expected = 56u64 + 3 + (24 + 10_240);
    // The scoped Query is created BEFORE order/group field resolution: the
    // fluent field ops lower textual paths against the scope bound at
    // construction, so an unscoped query would record a dictionary refusal
    // and silently drop the path (`with_scope` never re-resolves it).
    let request = request(
        Query::from("rows").with_scope(dict.clone()).group_by("pad"),
        1024,
        &dict,
        wire_scope.clone(),
    );
    let scope =
        ExecScope::root_with_result_size(&request.limits, true).with_scopes(request.scopes.clone());
    assert_eq!(
        run(&request, &resolver, &scope).await.unwrap_err(),
        BatchError::LimitExceeded {
            kind: LimitKind::ResultBytes,
            actual: expected,
            max: 1024,
        },
    );
    assert_eq!(scope.bytes(), expected);
}

/// `count` rows of 1 KiB in a fresh table, with `pad` equal or distinct.
async fn pads(count: usize, distinct: bool) -> Resolver {
    let resolver = Resolver(
        RepoInstance::from_factory(
            "main".into(),
            BoxRepoFactory::in_memory(),
            vec![TableConfig::new("rows")],
        )
        .await
        .unwrap(),
    );
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    let scope = interned_scope(&resolver).await;
    let mut seed = Batch::new();
    let rows = (0..count).map(|i| {
        let tail = if distinct { i } else { 0 };
        doc()
            .set("pad", format!("{}{tail:04}", "x".repeat(1020)))
            .unwrap()
    });
    seed.try_insert("seed", insert("rows").rows(rows), scope.as_ref())
        .unwrap();
    seed.scopes([wire_scope]);
    let request = seed.build();
    let exec = ExecScope::root(&request.limits).with_scopes(request.scopes.clone());
    run(&request, &resolver, &exec).await.unwrap();
    resolver
}

/// The bytes a read of `resolver` takes under a 16 KiB cap, or its refusal.
async fn bytes_of(resolver: &Resolver, query: Query) -> Result<u64, BatchError> {
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    let dict = interned_scope(resolver).await;
    let request = request(query, 16 * 1024, &dict, wire_scope);
    let scope =
        ExecScope::root_with_result_size(&request.limits, true).with_scopes(request.scopes.clone());
    run(&request, resolver, &scope).await?;
    Ok(scope.bytes())
}

// Each of these retained or charged every matching row before and was refused
// at 8 rows and at 200.
#[tokio::test]
async fn aggregates_and_top_k_are_charged_for_what_they_hold() {
    let few = pads(40, false).await;
    let many = pads(200, false).await;
    let dict = interned_scope(&few).await;
    let many_dict = interned_scope(&many).await;
    let count = |dict: &Rc<dyn FieldResolver>| {
        let item = select::agg_fn(&**dict, "count", "pad", 0).unwrap();
        Query::from("rows").with_scope(dict.clone()).select([item])
    };
    for (name, small, large) in [
        ("count", count(&dict), count(&many_dict)),
        (
            "group by",
            Query::from("rows").with_scope(dict.clone()).group_by("pad"),
            Query::from("rows")
                .with_scope(many_dict.clone())
                .group_by("pad"),
        ),
        (
            "top-k",
            Query::from("rows")
                .with_scope(dict.clone())
                .order_by_asc("pad")
                .limit(2),
            Query::from("rows")
                .with_scope(many_dict.clone())
                .order_by_asc("pad")
                .limit(2),
        ),
    ] {
        let small = bytes_of(&few, small).await.unwrap();
        let large = bytes_of(&many, large).await.unwrap();
        assert_eq!(small, large, "{name}: the charge follows the answer");
    }
}

// What grows with the values stays charged.
#[tokio::test]
async fn an_aggregate_over_distinct_values_is_still_refused() {
    let resolver = pads(40, true).await;
    let dict = interned_scope(&resolver).await;
    let query = Query::from("rows")
        .with_scope(dict.clone())
        .select([select::agg_fn(&*dict, "count_distinct", "pad", 0).unwrap()]);
    assert!(matches!(
        bytes_of(&resolver, query).await,
        Err(BatchError::LimitExceeded {
            kind: LimitKind::ResultBytes,
            ..
        })
    ));
}

// Raw input and discarded projections remain charged, but cannot erase
// the uncharged output payload at completion.
#[test]
fn intermediate_bytes_do_not_credit_uncharged_output() {
    let limits = BatchLimits::default();
    let scope = ExecScope::root_with_result_size(&limits, true);
    let meter = ScopeRowMeter::new(&scope, None).unwrap();
    meter.charge(10_296).unwrap();
    meter
        .finish(&QueryResult::records_only(vec![QueryRecord::Direct(
            QueryValue::Int(1),
        )]))
        .unwrap();
    // raw + 144 = 32 result + 40 sequence + 32 record + 16 value
    //             + 24 empty corrupt-records list shell
    assert_eq!(scope.bytes(), 10_440);
}

// Overlap is deterministic: another read charges between this read's row
// and completion. A global before/after delta would incorrectly steal the
// result envelope.
#[test]
fn local_credit_does_not_consume_another_reads_charge() {
    let limits = BatchLimits::default();
    let scope = ExecScope::root_with_result_size(&limits, true);
    let meter = ScopeRowMeter::new(&scope, None).unwrap();
    let row = QueryRecord::Direct(QueryValue::Str("x".into()));
    meter.charge_record(&row).unwrap(); // 48 + 24 + 1 = 73
    scope.charge_bytes(80).unwrap();
    meter
        .finish(&QueryResult {
            records: vec![row],
            ..QueryResult::default()
        })
        .unwrap();
    // 73 + unrelated 80 + own envelope 80 (153 result − 73 credit:
    // 32 + sequence 40 + record 32 + value 25 + empty corrupt shell 24)
    assert_eq!(scope.bytes(), 233);
}

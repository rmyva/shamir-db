//! W10: hand-derived totals, real table sinks, no timing oracle.

use std::rc::Rc;

use futures::StreamExt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::write::{doc, insert};
use shamir_query_builder::Query;
use shamir_query_types::batch::{BatchLimits, BatchRequest, BatchResponse, LimitKind};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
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
use crate::table::record_cow::RecordCow;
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

/// Decode the `pad` string cell of one stored row, addressed by the
/// fixture's `FieldId`. The read arm returns raw id-keyed storage msgpack
/// (`QueryRecord::IdBytes`, §14 fixed ID encoding); the map keys are BIN
/// field keys whose byte width is the interner's minimal little-endian
/// width, so the lookup zero-pads instead of assuming one key length.
fn pad_cell(record: &QueryRecord, id: FieldId) -> String {
    let QueryRecord::IdBytes(bytes) = record else {
        panic!("expected id-keyed IdBytes record, got {record:?}");
    };
    let row = rmpv::decode::read_value(&mut std::io::Cursor::new(bytes.as_slice()))
        .expect("stored row must be valid msgpack");
    let rmpv::Value::Map(entries) = row else {
        panic!("stored row must be an id-keyed msgpack map");
    };
    let keyed = entries.iter().find(|(key, _)| {
        matches!(key, rmpv::Value::Binary(bytes) if {
            bytes.len() <= 8 && {
                let mut le = [0u8; 8];
                le[..bytes.len()].copy_from_slice(bytes);
                u64::from_le_bytes(le) == id.get()
            }
        })
    });
    match keyed {
        Some((_, rmpv::Value::String(text))) => text
            .as_str()
            .expect("pad cell must be valid UTF-8")
            .to_owned(),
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
    run(&request, &resolver, &ExecScope::root(&request.limits))
        .await
        .unwrap();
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
    run(&request, resolver, &ExecScope::root(&request.limits))
        .await
        .unwrap();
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
// returns raw id-keyed storage msgpack, so `ScopeRowMeter` charges
// 72 + row bytes per scanned row; the stop happens at the FIRST row's
// charge. The typed failure must survive DbError::Io.
#[tokio::test]
async fn three_sinks_stop_at_first_row_and_opt_out_is_unchanged() {
    let resolver = setup().await;
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    add_second_row(&resolver).await;
    let dict = interned_scope(&resolver).await;
    let pad = pad_field_id(&resolver).await;
    // The stored-row byte size is measured from the REAL bytes on disk
    // (same source of truth as grouped_raw_input below), never assumed.
    let table = resolver.0.get_table("rows").await.unwrap();
    let stream = table.list_stream(16);
    futures::pin_mut!(stream);
    let first = stream.next().await.unwrap().unwrap();
    // Both fixture rows fit one raw batch (batch_size 16 >= 2), the same
    // batching grouped_raw_input asserts below.
    assert_eq!(first.len(), 2);
    let raw_len = match &first[0].1 {
        RecordCow::Borrowed(bytes) => bytes.len(),
        RecordCow::Owned(value) => value.to_bytes().unwrap().len(),
    };
    // ScopeRowMeter charges a fixed 72-byte row shell + the raw row bytes;
    // the stop fires at the FIRST row's charge.
    let stop_charge = 72u64 + raw_len as u64;
    for query in [
        Query::from("rows"),
        Query::from("rows")
            .with_scope(dict.clone())
            .order_by_asc("pad"),
        Query::from("rows").count_total(true),
    ] {
        let request = request(query, 1024, &dict, wire_scope.clone());
        let scope = ExecScope::root_with_result_size(&request.limits, true);
        assert_eq!(
            run(&request, &resolver, &scope).await.unwrap_err(),
            BatchError::LimitExceeded {
                kind: LimitKind::ResultBytes,
                actual: stop_charge,
                max: 1024,
            },
        );
        assert_eq!(scope.bytes(), stop_charge);
        let off = ExecScope::root(&request.limits);
        let response = run(&request, &resolver, &off).await.unwrap();
        let records = &response.results[&OpSlot(0)].records;
        assert_eq!(records.len(), 2);
        // Compare complete rows without depending on scan order: decode the
        // id-keyed `pad` cell addressed by the fixture's FieldId.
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
    // The stored-row byte size is measured from the REAL bytes on disk
    // (same source of truth as three_sinks and grouped_raw_input), never
    // assumed. One SELECT read finishes at 408 + row bytes: 32 result
    // shell + sequence(1) 40 + record 32 + IdBytes payload (24 shell + row
    // bytes) + empty corrupt-records list shell 24 + stats 256; the scan
    // charge (72 + row bytes) is credited back in full.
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
    let raw_len = match &first[0].1 {
        RecordCow::Borrowed(bytes) => bytes.len(),
        RecordCow::Owned(value) => value.to_bytes().unwrap().len(),
    } as u64;
    let select_finish = 408 + raw_len;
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
        let scope = ExecScope::root_with_result_size(&request.limits, true);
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

// Raw aggregate input pays 56 + encoded bytes and receives no output credit.
#[tokio::test]
async fn grouped_raw_input_stops_before_aggregate_materialization() {
    let resolver = setup().await;
    let wire_scope = test_repo_scope(&resolver.0, "main").await;
    add_second_row(&resolver).await;
    let dict = interned_scope(&resolver).await;
    let table = resolver.0.get_table("rows").await.unwrap();
    let stream = table.list_stream(16);
    futures::pin_mut!(stream);
    let batch = stream.next().await.unwrap().unwrap();
    assert_eq!(batch.len(), 2);
    let raw_len = match &batch[0].1 {
        RecordCow::Borrowed(bytes) => bytes.len(),
        RecordCow::Owned(value) => value.to_bytes().unwrap().len(),
    };
    let expected = 56 + raw_len as u64;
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
    let scope = ExecScope::root_with_result_size(&request.limits, true);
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

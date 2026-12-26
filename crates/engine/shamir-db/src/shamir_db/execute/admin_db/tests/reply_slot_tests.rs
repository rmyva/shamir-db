//! Producer → expected-slot reader for the registered admin reply families.
//!
//! Each test runs the REAL producer (the admin executor through the network
//! entries `execute_with_admin_options` / `tx_execute_with_options` and the
//! embedded `execute`) and reads the answer with a mirror of the client's
//! documented slot contract
//! (`crates/client/shamir-client/src/client/api/replication_status_slot.rs`):
//! exactly one typed record. Nothing here re-derives a slot from a key name.

use crate::access::Actor;
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::{AdminExecOptions, ShamirDb, TxExecOptions};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{doc, insert, FieldResolver};
use shamir_query_builder::{ddl, Query};
use shamir_query_types::admin::{SeedStatusRow, SeedSubscriptionLiveStatus};
use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::receipts::ListSubscriptionsReceipt;
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};

use crate::shamir_db::dict_scope::field_scope;

fn to_hex(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        hex.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
    }
    hex
}

/// One database with an empty in-memory repo (a table for the lookalike row);
/// the replication catalogue is empty, so the status envelope is the shared
/// empty vector.
async fn home() -> ShamirDb {
    let home = ShamirDb::init_memory().await.unwrap();
    home.create_db("app").await.expect("create_db");
    home.add_repo(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add_repo");
    home
}

fn request(batch: &Batch) -> crate::query::batch::BatchRequest {
    batch.try_build().expect("batch request encoding")
}

fn result_of(response: crate::query::batch::BatchResponse, slot: u64, alias: &str) -> QueryResult {
    response
        .results
        .get(&OpSlot(slot))
        .cloned()
        .unwrap_or_else(|| panic!("batch lost slot {slot} ({alias})"))
}

async fn execute_result(home: &ShamirDb, batch: &Batch, slot: u64, alias: &str) -> QueryResult {
    let response = home
        .execute_with_admin_options(
            Actor::System,
            "app",
            &request(batch),
            AdminExecOptions {
                policy: ExecPolicy::EMBEDDED,
                repo_admin_observer: None,
                cancel: None,
            },
        )
        .await
        .expect("admin execute");
    result_of(response, slot, alias)
}

async fn embedded_result(home: &ShamirDb, batch: &Batch, slot: u64, alias: &str) -> QueryResult {
    let response = home
        .execute("app", &request(batch))
        .await
        .expect("embedded execute");
    result_of(response, slot, alias)
}

async fn tx_result(home: &ShamirDb, batch: &Batch, slot: u64, alias: &str) -> QueryResult {
    let (mut tx, _guard, _) = home
        .tx_begin("app", "main", "snapshot")
        .await
        .expect("tx_begin");
    let response = home
        .tx_execute_with_options(
            Actor::System,
            "app",
            &request(batch),
            &mut tx,
            TxExecOptions {
                policy: ExecPolicy::EMBEDDED,
                deadline_cap: None,
                repo_admin_observer: None,
                cancel: None,
            },
        )
        .await
        .expect("tx execute");
    result_of(response, slot, alias)
}

/// The client's expected-slot contract, mirrored: exactly one record, the
/// typed live-status envelope (any other typed id and any non-typed record are
/// refused). Returns the subscription count. Nothing here re-derives a slot
/// from a key name.
fn read_status_slot(result: &QueryResult, alias: &str) -> Result<usize, String> {
    let [record] = result.records.as_slice() else {
        return Err(format!(
            "{alias}: {} records, expected exactly one",
            result.records.len()
        ));
    };
    match record {
        QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::SeedRepositoryStatusLive(envelope) => Ok(envelope.subscriptions.len()),
            other => Err(format!("{alias}: unexpected typed reply {other:?}")),
        },
        QueryRecord::Result(value, _) => Err(format!(
            "{alias}: reply carried a non-typed result record {value:?}"
        )),
        QueryRecord::Full(value, _) => {
            Err(format!("{alias}: reply carried a row record {value:?}"))
        }
        other => Err(format!("{alias}: unsupported record {other:?}")),
    }
}

fn status_batch(alias: &str) -> Batch {
    let mut batch = Batch::new();
    batch.id(1);
    batch.op(alias, ddl::replication_status());
    batch
}

/// The batch entry point answers the ID 8 slot, and the bytes it carries are
/// the numeric envelope of the shared empty vector
/// (`typed-reply-seed-status-empty-envelope`, `numeric_vectors.json`).
#[tokio::test]
async fn numeric_status_execute_answers_the_typed_id8_slot() {
    let home = home().await;
    let result = execute_result(&home, &status_batch("status"), 0, "status").await;
    let subscriptions = read_status_slot(&result, "status").expect("ID 8 slot");
    assert_eq!(
        subscriptions, 0,
        "empty catalogue is legitimate, got {subscriptions} subscriptions"
    );
    let dto = TypedReplyDto::SeedRepositoryStatusLive(SeedSubscriptionLiveStatus {
        subscriptions: Vec::<SeedStatusRow>::new(),
    });
    let bytes = wire_encode(&dto).expect("numeric envelope encode");
    let decoded: TypedReplyDto = wire_decode(&bytes).expect("strict reader decode");
    assert_eq!(
        to_hex(&bytes),
        "8108810090",
        "actual {} / expected 8108810090 (empty ID 8 envelope, first difference at offset 0)",
        to_hex(&bytes)
    );
    assert_eq!(decoded, dto, "producer bytes decode through the reader");
}

/// The interactive-tx entry point answers the same slot; the record is not a
/// batch-only convenience.
#[tokio::test]
async fn numeric_status_tx_execute_answers_the_typed_id8_slot() {
    let home = home().await;
    let result = tx_result(&home, &status_batch("status"), 0, "status").await;
    let subscriptions = read_status_slot(&result, "status").expect("ID 8 slot in a tx");
    assert_eq!(subscriptions, 0);
}

/// Two aliases in one batch keep their own carriers: the status family is the
/// typed ID 8 slot, and the list family answers with ITS OWN typed record (id
/// 11, `ListSubscriptionsReceipt`) on both entries — never the status slot 8,
/// never the other family's id.
#[tokio::test]
async fn multiple_aliases_keep_status_and_list_in_their_own_carriers() {
    let home = home().await;
    let mut batch = Batch::new();
    batch.id(2);
    batch.op("status", ddl::replication_status());
    batch.op("list", ddl::list_subscriptions());

    let status = execute_result(&home, &batch, 0, "status").await;
    let list = execute_result(&home, &batch, 1, "list").await;
    let embedded_list = embedded_result(&home, &batch, 1, "list").await;

    read_status_slot(&status, "status").expect("the status alias keeps the ID 8 slot");
    // The list reply is a typed record of its OWN family: reading it with the
    // status slot contract must fail on the family (not on the typed-ness).
    let refusal = read_status_slot(&list, "list")
        .expect_err("the list alias must never answer the status slot");
    assert!(
        refusal.contains("unexpected typed reply"),
        "the list reply is a typed record of its OWN family, got: {refusal}"
    );
    for (entry, result) in [("network", &list), ("embedded", &embedded_list)] {
        let [QueryRecord::TypedReply(dto)] = result.records.as_slice() else {
            panic!(
                "the {entry} list reply is one typed record, got {:?}",
                result.records
            );
        };
        let TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt { subscriptions }) = &**dto
        else {
            panic!("the {entry} list reply carries the id-11 receipt, got {dto:?}");
        };
        assert!(
            subscriptions.is_empty(),
            "the empty catalogue is legitimate, got {subscriptions:?}"
        );
    }
}

/// The embedded entry answers the same typed ID 8 slot record as the network
/// entry.
#[tokio::test]
async fn embedded_status_is_the_typed_id8_slot() {
    let home = home().await;
    let result = embedded_result(&home, &status_batch("status"), 0, "status").await;
    let subscriptions = read_status_slot(&result, "status").expect("embedded ID 8 slot");
    assert_eq!(subscriptions, 0);
    let [QueryRecord::TypedReply(dto)] = result.records.as_slice() else {
        panic!(
            "the embedded status arm must emit one typed reply record, got {:?}",
            result.records
        );
    };
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = &**dto else {
        panic!("the embedded status reply must carry the seed-status envelope, got {dto:?}");
    };
    assert!(
        envelope.subscriptions.is_empty(),
        "empty catalogue is legitimate, got {:?}",
        envelope.subscriptions
    );
}

/// A user row whose field name matches the service-owned envelope key is row
/// data: no resemblance rule may promote it into the status slot.
#[tokio::test]
async fn a_user_row_shaped_like_the_status_envelope_is_not_projected() {
    let home = home().await;
    let mut seed = Batch::new();
    seed.id(3);
    let repo_scope = field_scope(&home, "app", "main", &["subscriptions", "name"]).await;
    let seed_row = doc()
        .set(
            "subscriptions",
            FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
        )
        .expect("field")
        .set("name", "lookalike")
        .expect("field");
    seed.op_silent(
        "seed",
        insert("rows")
            .row(seed_row)
            .build(repo_scope.resolver.as_ref())
            .expect("seed insert build"),
    );
    seed.scopes([repo_scope.scope]);
    home.execute("app", &request(&seed)).await.expect("seed");

    let mut batch = Batch::new();
    batch.id(4);
    batch
        .try_query("rows", Query::from("rows"))
        .expect("rows query");
    let result = execute_result(&home, &batch, 0, "rows").await;

    let refusal = read_status_slot(&result, "rows").expect_err("a user row is not a protocol slot");
    assert!(
        refusal.contains("row record"),
        "the row must stay a row carrier, got: {refusal}"
    );
    let [QueryRecord::Full(row, _)] = result.records.as_slice() else {
        panic!("one row record expected, got {:?}", result.records);
    };
    let shamir_query_types::write::DVal::Map(fields) = row else {
        panic!("the row record carries a DVal map, got {row:?}");
    };
    let subs_id = repo_scope
        .resolver
        .field("subscriptions")
        .expect("fixture field subscriptions");
    let subscriptions = fields.get(&subs_id).expect("the user's own field");
    assert_eq!(
        subscriptions,
        &shamir_query_types::write::DVal::Array(vec![
            shamir_query_types::write::DVal::Int(1),
            shamir_query_types::write::DVal::Int(2),
        ]),
        "the user's own `subscriptions` list is served unchanged, got {subscriptions:?}"
    );
}

/// A nested sub-batch keeps its inner results as typed records in the
/// `QueryResultValue::SubBatch` map: the nested typed reply survives the
/// lowering instead of being flattened into the outer `value`. Pinned here so
/// the boundary cannot drift silently.
#[tokio::test]
async fn nested_status_lowers_to_the_payload_map_not_the_outer_slot() {
    let home = home().await;
    let mut inner = Batch::new();
    inner.id(5);
    inner.op("status", ddl::replication_status());
    let mut outer = Batch::new();
    outer.id(6);
    outer.sub_batch_no_bind("sub", inner.try_build().expect("inner request encoding"));

    let result = execute_result(&home, &outer, 0, "sub").await;
    assert!(
        result.records.is_empty(),
        "a sub-batch reports its body in `value`, got {} records",
        result.records.len()
    );
    let value = result.value.as_ref().expect("sub-batch value");
    let QueryResultValue::SubBatch(children) = value else {
        panic!("sub-batch value is a slot-keyed map, got {value:?}");
    };
    let inner_result = children
        .get(&OpSlot(0))
        .expect("the inner alias keeps its own result");
    let [record] = inner_result.records.as_slice() else {
        panic!("one inner record, got {}", inner_result.records.len());
    };
    let QueryRecord::TypedReply(dto) = record else {
        panic!("the nested typed reply is preserved, got {record:?}");
    };
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = &**dto else {
        panic!("the nested reply is the status envelope, got {dto:?}");
    };
    assert!(
        envelope.subscriptions.is_empty(),
        "the nested typed reply carries its envelope, got {:?}",
        envelope.subscriptions
    );
}

// #2613: a purge whose journal tail drain fails must be refused, not
// answered with a success row — the undrained tail would survive the purge.
// The fault is injected through the `FAIL_PURGE_DRAIN` task-local; the same
// request without the scope still succeeds.
#[tokio::test]
async fn a_purge_with_a_failed_journal_drain_is_refused() {
    let home = home().await;
    let mut b = Batch::new();
    b.id(3);
    b.purge_history(
        "ph",
        ddl::purge_history(
            "rows",
            shamir_query_types::admin::PurgeScope::OlderThanAge { age_secs: 0 },
        )
        .hmac("dummy")
        .build()
        .expect("build PurgeHistory"),
    );

    let failed = super::super::admin_retention::FAIL_PURGE_DRAIN
        .scope((), home.execute("app", &request(&b)))
        .await;
    assert!(
        failed.is_err(),
        "the injected drain failure must refuse the purge"
    );

    // Control: without the scope the drain succeeds and the purge answers.
    let ok = home.execute("app", &request(&b)).await;
    assert!(
        ok.is_ok(),
        "the same purge succeeds without the fault: {ok:?}"
    );
}

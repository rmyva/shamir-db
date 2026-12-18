//! Producer → expected-slot reader for the registered admin reply families.
//!
//! Each test runs the REAL producer (the admin executor through the network-
//! shaped `execute_with_admin_options` / `tx_execute_with_options` entries)
//! and reads the answer with a mirror of the client's documented slot
//! contract (`crates/client/shamir-client/src/client/api/replication_status_slot.rs`):
//! a numeric request must be answered by exactly one typed record, a named
//! request by exactly one Direct row whose strict named decode is the same
//! envelope. Nothing here re-derives a slot from a key name.

use crate::access::Actor;
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::{AdminExecOptions, AdminReplyCodec, ShamirDb, TxExecOptions};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{doc, insert, FieldResolver};
use shamir_query_builder::{ddl, Query};
use shamir_query_types::admin::SeedSubscriptionLiveStatus;
use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::QueryResultValue;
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
    batch
        .to_request_via_msgpack()
        .expect("batch request encoding")
}

fn result_of(response: crate::query::batch::BatchResponse, slot: u64, alias: &str) -> QueryResult {
    response
        .results
        .get(&OpSlot(slot))
        .cloned()
        .unwrap_or_else(|| panic!("batch lost slot {slot} ({alias})"))
}

async fn execute_result(
    home: &ShamirDb,
    batch: &Batch,
    slot: u64,
    alias: &str,
    codec: AdminReplyCodec,
) -> QueryResult {
    let response = home
        .execute_with_admin_options(
            Actor::System,
            "app",
            &request(batch),
            AdminExecOptions {
                policy: ExecPolicy::EMBEDDED,
                repo_admin_observer: None,
                cancel: None,
                admin_codec: codec,
            },
        )
        .await
        .expect("admin execute");
    result_of(response, slot, alias)
}

async fn tx_result(
    home: &ShamirDb,
    batch: &Batch,
    slot: u64,
    alias: &str,
    codec: AdminReplyCodec,
) -> QueryResult {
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
                admin_codec: codec,
            },
        )
        .await
        .expect("tx execute");
    result_of(response, slot, alias)
}

/// The client's expected-slot contract, mirrored: exactly one record; a
/// numeric body must be the typed live-status envelope (any other typed id
/// and any Direct row are refused); a named body must strictly decode the
/// same envelope out of the Direct row.
fn read_status_slot(
    result: &QueryResult,
    codec: AdminReplyCodec,
    alias: &str,
) -> Result<SeedSubscriptionLiveStatus, String> {
    let [record] = result.records.as_slice() else {
        return Err(format!(
            "{alias}: {} records, expected exactly one",
            result.records.len()
        ));
    };
    match record {
        QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::SeedRepositoryStatusLive(envelope) => Ok(envelope.clone()),
            other => Err(format!("{alias}: unexpected typed reply {other:?}")),
        },
        QueryRecord::Direct(payload) => {
            if codec == AdminReplyCodec::Numeric {
                return Err(format!(
                    "{alias}: numeric reply carried a Direct record {payload:?}"
                ));
            }
            let bytes = rmp_serde::to_vec_named(payload)
                .map_err(|error| format!("{alias}: payload encode {error}"))?;
            rmp_serde::from_slice(&bytes)
                .map_err(|error| format!("{alias}: payload decode {error}"))
        }
        QueryRecord::Full(value, _) => Err(format!(
            "{alias}: numeric reply carried a row record {value:?}"
        )),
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
    let result = execute_result(
        &home,
        &status_batch("status"),
        0,
        "status",
        AdminReplyCodec::Numeric,
    )
    .await;
    let envelope =
        read_status_slot(&result, AdminReplyCodec::Numeric, "status").expect("ID 8 slot");
    assert!(
        envelope.subscriptions.is_empty(),
        "empty catalogue is legitimate, got {:?}",
        envelope.subscriptions
    );
    let dto = TypedReplyDto::SeedRepositoryStatusLive(envelope);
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
    let result = tx_result(
        &home,
        &status_batch("status"),
        0,
        "status",
        AdminReplyCodec::Numeric,
    )
    .await;
    let envelope =
        read_status_slot(&result, AdminReplyCodec::Numeric, "status").expect("ID 8 slot in a tx");
    assert!(envelope.subscriptions.is_empty());
}

/// Two aliases in one batch keep their own carriers: the status family is the
/// slot, the pending list family stays the embedded Direct row — in BOTH
/// codecs, byte for byte.
#[tokio::test]
async fn multiple_aliases_keep_status_and_list_in_their_own_carriers() {
    let home = home().await;
    let mut batch = Batch::new();
    batch.id(2);
    batch.op("status", ddl::replication_status());
    batch.op("list", ddl::list_subscriptions());

    let numeric_status = execute_result(&home, &batch, 0, "status", AdminReplyCodec::Numeric).await;
    let numeric_list = execute_result(&home, &batch, 1, "list", AdminReplyCodec::Numeric).await;
    let named_list = execute_result(&home, &batch, 1, "list", AdminReplyCodec::Named).await;

    read_status_slot(&numeric_status, AdminReplyCodec::Numeric, "status")
        .expect("the status alias keeps the ID 8 slot");
    let refusal = read_status_slot(&numeric_list, AdminReplyCodec::Numeric, "list")
        .expect_err("the list alias must never answer the status slot");
    assert!(
        refusal.contains("row record"),
        "the numeric list reply stays a row carrier, got: {refusal}"
    );
    let [numeric_record] = numeric_list.records.as_slice() else {
        panic!("one list record, got {}", numeric_list.records.len());
    };
    let [named_record] = named_list.records.as_slice() else {
        panic!("one named list record, got {}", named_list.records.len());
    };
    // Direct rows retain their named representation in both codecs (the
    // generic named serializer is the codec-independent carrier byte for
    // byte; the numeric wire refuses Direct rows by design).
    assert_eq!(
        rmp_serde::to_vec_named(numeric_record).expect("numeric list encode"),
        rmp_serde::to_vec_named(named_record).expect("named list encode"),
        "a pending carrier must be codec-independent"
    );
}

/// The named arm never fabricates a slot: it is the Direct envelope the
/// legacy reader decodes.
#[tokio::test]
async fn named_status_stays_the_direct_envelope() {
    let home = home().await;
    let result = execute_result(
        &home,
        &status_batch("status"),
        0,
        "status",
        AdminReplyCodec::Named,
    )
    .await;
    assert!(
        !matches!(result.records.first(), Some(QueryRecord::TypedReply(_))),
        "the named arm must not emit a typed reply record, got {:?}",
        result.records
    );
    let envelope =
        read_status_slot(&result, AdminReplyCodec::Named, "status").expect("named envelope");
    assert!(envelope.subscriptions.is_empty());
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
    let result = execute_result(&home, &batch, 0, "rows", AdminReplyCodec::Numeric).await;

    let refusal = read_status_slot(&result, AdminReplyCodec::Numeric, "rows")
        .expect_err("a user row is not a protocol slot");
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
    outer.sub_batch_no_bind(
        "sub",
        inner
            .to_request_via_msgpack()
            .expect("inner request encoding"),
    );

    let result = execute_result(&home, &outer, 0, "sub", AdminReplyCodec::Numeric).await;
    assert!(
        result.records.is_empty(),
        "a sub-batch reports its body in `value`, got {} records",
        result.records.len()
    );
    let value = result.value.as_ref().expect("sub-batch value");
    let QueryResultValue::SubBatch(children) = value else {
        panic!("numeric sub-batch value is a slot-keyed map, got {value:?}");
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

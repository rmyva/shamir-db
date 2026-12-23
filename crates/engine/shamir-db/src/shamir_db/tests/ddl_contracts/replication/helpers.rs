//! Shared helpers for the replication DDL-contract tests.
//!
//! Split out of the former `replication_ddl_tests.rs` (layout cap); the
//! tests live in the sibling `*_tests.rs` files in this folder.

use shamir_query_builder::batch::Batch;
use shamir_query_types::read::OpSlot;
use shamir_query_types::write::DVal;

use crate::shamir_db::dict_scope;
use crate::types::value::QueryValue;
use crate::ShamirDb;

pub async fn setup() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    // `execute` resolves the target db before dispatching admin ops; the
    // repl catalogue itself lives in the `system` repo, but the call needs a
    // valid db context.
    shamir.create_db("testdb").await.expect("create_db");
    shamir
}

/// Decode the single declaration-order payload member of a numeric admin
/// reply row (`Result(DVal::Array(values), None)`).
pub fn admin_payload(resp: &crate::query::batch::BatchResponse, slot: u64) -> DVal {
    match &resp.results[&OpSlot(slot)].records[0] {
        shamir_query_types::read::QueryRecord::Result(DVal::Array(values), _) => {
            assert_eq!(values.len(), 1, "one declaration-order payload member");
            values[0].clone()
        }
        other => panic!("expected a numeric admin reply row, got {other:?}"),
    }
}

/// Decode the declaration-order payload members of a numeric admin reply
/// row (`Result(DVal::Array(values), None)`).
pub(super) fn admin_payload_values(
    resp: &crate::query::batch::BatchResponse,
    slot: u64,
) -> &[DVal] {
    match &resp.results[&OpSlot(slot)].records[0] {
        shamir_query_types::read::QueryRecord::Result(DVal::Array(values), None) => values,
        other => panic!("expected a result array, got {other:?}"),
    }
}

/// Run a one-op batch and decode the typed catalogue list reply (ids 11/12).
///
/// The former map-valued refusal is gone: the list families answer with
/// `TypedReplyDto::ListSubscriptions` / `ListPublications` records, and the
/// persistence intent of every caller is preserved by decoding the receipt
/// (and reading the system store where the caller already did).
pub async fn list_reply_typed(
    shamir: &ShamirDb,
    id: u64,
    op: shamir_query_types::batch::BatchOp,
) -> shamir_query_types::read::receipts::TypedReplyDto {
    let mut b = Batch::new();
    b.id(id);
    b.op("probe", op);
    let resp = shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap_or_else(|e| panic!("typed list reply must succeed: {e}"));
    match &resp.results[&OpSlot(0)].records[0] {
        shamir_query_types::read::QueryRecord::TypedReply(dto) => (**dto).clone(),
        other => panic!("expected a typed list reply record, got {other:?}"),
    }
}

/// Read one field of the stored subscription record from the system store.
pub async fn sub_field(shamir: &ShamirDb, name: &str, field: &str) -> Option<String> {
    let table = shamir.system_store().subscriptions_table().await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let refs = crate::types::common::new_map();
    let ctx = crate::query::filter::FilterContext::new(interner, &refs);
    let query = crate::query::read::ReadQuery::new("subscriptions").filter(dict_scope::eq_filter(
        interner,
        "name",
        crate::query::filter::FilterValue::String(name.to_string()),
    ));
    let result = table.read(&query, &ctx).await.unwrap();
    result.records.first().and_then(|r| {
        r.as_value()
            .get(field)
            .and_then(|v| v.as_str())
            .map(String::from)
    })
}

/// Raw subscription-row read (status/list only project a subset of fields).
pub async fn sub_row(shamir: &ShamirDb, name: &str) -> QueryValue {
    let table = shamir.system_store().subscriptions_table().await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let refs = crate::types::common::new_map();
    let ctx = crate::query::filter::FilterContext::new(interner, &refs);
    table
        .read(
            &crate::query::read::ReadQuery::new("subscriptions").filter(dict_scope::eq_filter(
                interner,
                "name",
                crate::query::filter::FilterValue::String(name.to_string()),
            )),
            &ctx,
        )
        .await
        .unwrap()
        .records
        .remove(0)
        .as_value()
        .into_owned()
}

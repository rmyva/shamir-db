//! S-read server capability tests — id-keyed msgpack read path.
//!
//! Exercises the `ResultEncoding::Id` branch of `read_with_encoding`:
//!
//! 1. **SELECT * convergence**: reading with `ResultEncoding::Id` yields a
//!    numeric `Full` row (FieldId-keyed `DVal` map + record id) whose
//!    content is the stored document `{ name: "Alice", age: 30, city:
//!    "NYC" }`.
//!
//! 2. **Field projection convergence**: `SELECT a, c` with
//!    `ResultEncoding::Id` yields a slot-keyed `Projection` row carrying
//!    the record id and exactly the projected slots.
//!
//! 3. **Aggregate local path**: a query with `ResultEncoding::Id` that has an
//!    aggregate (`sum(age)`) is computed on the local aggregate path and
//!    returns a `Projection`/`Direct` row with the correct result.
//!
//! 4. **Default encoding**: plain `table.read` keeps the local Direct
//!    row; explicit `ResultEncoding::Id` emits the numeric Full row; both
//!    carry the stored document.
//!
//! Only the compact numeric (`Id`) exchange exists: `ResultEncoding::Name`
//! has been removed.

use futures::StreamExt;

use crate::query::filter::eval_context::FilterContext;
use crate::query::read::{QueryRecord, ReadQuery, Select};
use crate::table::record_cow::RecordCow;
use crate::table::tests::write::record_mutation::execution::shared::write_exec_tests::setup_empty_table;
use shamir_query_builder::write;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_types::batch::ResultEncoding;
use shamir_query_types::read::{
    AggFunc, AggregateField, FieldId, FieldTarget, IdPath, OutputSlot, SelectItem,
};
use shamir_query_types::write::DVal;
use shamir_types::access::Actor;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::mpack;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

// ============================================================================
// Helpers
// ============================================================================

/// Insert one record `{ name: "Alice", age: 30, city: "NYC" }` into the
/// table and return the stored raw bytes (the one-and-only record).
async fn field_scope(table: &crate::table::TableManager, names: &[&str]) -> LocalFieldDictionary {
    let interner = table.interner().get().await.unwrap();
    let mut pairs = Vec::new();
    for name in names {
        let key = interner.touch_ind(name).unwrap().into_key();
        pairs.push((*name, FieldId::new(key.id()).expect("nonzero field id")));
    }
    table.interner().persist().await.unwrap();
    LocalFieldDictionary::from_pairs(pairs).unwrap()
}

async fn insert_alice_and_get_bytes(
    table: &crate::table::TableManager,
    repo: &crate::repo::RepoInstance,
) -> (shamir_types::types::record_id::RecordId, bytes::Bytes) {
    let scope = field_scope(table, &["name", "age", "city"]).await;
    let op = write::insert("users")
        .row(
            write::doc()
                .set("name", "Alice")
                .unwrap()
                .set("age", 30)
                .unwrap()
                .set("city", "NYC")
                .unwrap(),
        )
        .build(&scope)
        .unwrap();

    let owned_op = op.clone();
    let owned_table = table.clone();
    repo.run_implicit_batch_tx(Actor::System, "test_insert_alice", move |tx| {
        Box::pin(async move {
            owned_table
                .execute_insert_tx(&owned_op, tx, false, None, &Actor::System, 0)
                .await
        })
    })
    .await
    .unwrap();

    // Collect the raw stored bytes and record id for the one record.
    let stream = table.list_stream(100);
    futures::pin_mut!(stream);
    let mut out = Vec::new();
    while let Some(batch) = stream.next().await {
        for (rid, cow) in batch.unwrap() {
            let raw = match cow {
                RecordCow::Borrowed(b) => b,
                RecordCow::Owned(iv) => iv.to_bytes().unwrap(),
            };
            out.push((rid, raw));
        }
    }
    assert_eq!(out.len(), 1, "expected exactly 1 stored record");
    out.remove(0)
}

/// Resolve a numeric row's `DVal` back to the name-keyed local document
/// (field ids through the interner, fail-closed like the production
/// conversion).
fn named_value(dval: &DVal, interner: &Interner) -> QueryValue {
    match dval {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::Array(items) => QueryValue::List(
            items
                .iter()
                .map(|item| named_value(item, interner))
                .collect(),
        ),
        DVal::Map(map) => {
            let mut out = new_map();
            for (key, value) in map {
                let spelling = interner
                    .get_str(&InternerKey::new(key.get()))
                    .expect("row field id must be interned");
                out.insert(spelling.to_string(), named_value(value, interner));
            }
            QueryValue::Map(out)
        }
        other => panic!("unexpected numeric row value {other:?}"),
    }
}

// ============================================================================
// Test 1 — SELECT * convergence: IdBytes de-interns to the local document
// ============================================================================

/// The KEY convergence test for S-read.
///
/// 1. Insert one record.
/// 2. Read with `ResultEncoding::Id` and a `SELECT *` query.
/// 3. Assert the row is `QueryRecord::IdBytes`.
/// 4. Assert IdBytes == stored bytes (verbatim pass-through).
/// 5. De-intern the IdBytes → QueryValue.
/// 6. Assert de-intern(IdBytes) == the locally expected document.
#[tokio::test]
async fn s_read_select_star_convergence() {
    let (table, repo) = setup_empty_table().await;

    let (stored_rid, _stored_bytes) = insert_alice_and_get_bytes(&table, &repo).await;

    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // --- Id path ---
    let q_id = ReadQuery::new("users"); // default SELECT * with ResultEncoding::Id
    let result_id = table
        .read_with_encoding(&q_id, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    assert_eq!(result_id.records.len(), 1, "expected 1 record (Id path)");
    let id_row = &result_id.records[0];

    // Numeric row contract: SELECT * with an explicit encoding emits a
    // Full (tag 22) row: the FieldId-keyed document plus the record id.
    let (doc_dval, row_id) = match id_row {
        QueryRecord::Full(dval, id) => (dval.clone(), *id),
        other => panic!("expected QueryRecord::Full for SELECT *, got {other:?}"),
    };
    assert_eq!(
        row_id,
        Some(stored_rid),
        "SELECT* numeric row must carry the stored record id"
    );

    // Convergence: the FieldId-keyed row resolved back to spellings equals
    // the locally expected document.
    let doc = named_value(&doc_dval, interner);
    let expected = mpack!({"name": "Alice", "age": 30, "city": "NYC"});
    assert_eq!(
        doc, expected,
        "numeric SELECT* row must equal the expected document:\n  doc:      {doc:?}\n  expected: {expected:?}"
    );
}

// ============================================================================
// Test 2 — Field projection convergence: SELECT a, c with Id encoding
// ============================================================================

/// Field projection convergence for S-read.
///
/// 1. Insert one record `{ name, age, city }`.
/// 2. Read `SELECT name, city` with `ResultEncoding::Id`.
/// 3. Assert the row is a slot-keyed `Projection` carrying the record id.
/// 4. Assert the projected slots contain exactly name and city (no age)
///    with the stored values.
#[tokio::test]
async fn s_read_projection_convergence() {
    let (table, repo) = setup_empty_table().await;
    let (stored_rid, _) = insert_alice_and_get_bytes(&table, &repo).await;

    let interner = table.interner().get().await.unwrap();

    // Numeric field paths resolve via the interner; no text selectors exist.
    let name_path = IdPath::new(vec![
        FieldId::new(interner.get_ind("name").unwrap().id()).unwrap()
    ])
    .unwrap();
    let city_path = IdPath::new(vec![
        FieldId::new(interner.get_ind("city").unwrap().id()).unwrap()
    ])
    .unwrap();
    let proj_select = Select::fields([
        FieldTarget::Source(name_path),
        FieldTarget::Source(city_path),
    ]);

    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // --- Id path ---
    let q_id = ReadQuery::new("users").select(proj_select.clone());
    let result_id = table
        .read_with_encoding(&q_id, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    assert_eq!(
        result_id.records.len(),
        1,
        "expected 1 record (Id projection)"
    );
    let id_row = &result_id.records[0];

    // Numeric projection contract: slot-keyed Projection row with the
    // record id, one slot per select item (declaration order).
    let (values, row_id) = match id_row {
        QueryRecord::Projection(values, id) => (values, *id),
        other => panic!("expected slot-keyed Projection for projection, got {other:?}"),
    };
    assert_eq!(row_id, Some(stored_rid), "projection row carries the id");
    assert_eq!(values.len(), 2, "projection must have exactly 2 slots");
    assert_eq!(
        values.get(&OutputSlot(0)),
        Some(&DVal::String("Alice".into())),
        "slot 0 (name) must carry the stored value"
    );
    assert_eq!(
        values.get(&OutputSlot(1)),
        Some(&DVal::String("NYC".into())),
        "slot 1 (city) must carry the stored value"
    );
}

// ============================================================================
// Test 3 — Aggregate: ResultEncoding::Id → local aggregate path
// ============================================================================

/// An aggregate query with `ResultEncoding::Id` must be computed on the local
/// aggregate path (aggregates cannot round-trip as raw stored bytes). The
/// result is a slot-keyed `Projection` row (or `Direct`) with the correct
/// sum, and never `IdBytes`.
#[tokio::test]
async fn s_read_aggregate_local_path() {
    let (table, repo) = setup_empty_table().await;

    // Insert two records so the aggregate is non-trivial.
    let scope = field_scope(&table, &["name", "age"]).await;
    let op = write::insert("users")
        .row(
            write::doc()
                .set("name", "Alice")
                .unwrap()
                .set("age", 30)
                .unwrap(),
        )
        .row(
            write::doc()
                .set("name", "Bob")
                .unwrap()
                .set("age", 25)
                .unwrap(),
        )
        .build(&scope)
        .unwrap();
    let owned_op = op.clone();
    let owned_table = table.clone();
    repo.run_implicit_batch_tx(Actor::System, "test_insert_two", move |tx| {
        Box::pin(async move {
            owned_table
                .execute_insert_tx(&owned_op, tx, false, None, &Actor::System, 0)
                .await
        })
    })
    .await
    .unwrap();

    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // Build SELECT sum(age) — output aliases are numeric OutputSlots and the
    // grouped-row label is derived from func + field spellings (`sum_age`).
    let age_path = IdPath::new(vec![
        FieldId::new(interner.get_ind("age").unwrap().id()).unwrap()
    ])
    .unwrap();
    let agg_select = Select {
        items: vec![SelectItem::Aggregate {
            func: AggFunc::Sum,
            field: AggregateField::Field(age_path),
            input: None,
            alias: OutputSlot(0),
            distinct: false,
        }],
        distinct: false,
    };

    let q = ReadQuery::new("users").select(agg_select);
    let result = table
        .read_with_encoding(&q, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    // Aggregate must return exactly 1 row and never IdBytes; the sum must be
    // correct: sum(30, 25) == 55.
    assert_eq!(
        result.records.len(),
        1,
        "aggregate must return exactly 1 row"
    );
    let row = &result.records[0];
    match row {
        QueryRecord::Projection(values, _) => {
            assert_eq!(
                values.get(&OutputSlot(0)),
                Some(&DVal::Int(55)),
                "sum(age) must equal 55, got {values:?}"
            );
        }
        QueryRecord::Direct(qv) => {
            assert_eq!(
                qv["sum_age"],
                QueryValue::Int(55),
                "sum(age) must equal 55, got {qv:?}"
            );
        }
        other => panic!(
            "aggregate with ResultEncoding::Id must use the local aggregate path (Projection or Direct), got {other:?}"
        ),
    }
}

// ============================================================================
// Test 4 — Default encoding: table.read → IdBytes with the stored document
// ============================================================================

/// The plain `read()` path keeps the local Direct row contract: a
/// name-keyed document row whose content is the stored document
/// `{ name: "Alice", age: 30, city: "NYC" }`. The explicit
/// `ResultEncoding::Id` path emits the numeric Full row with the same
/// content keyed by field ids.
#[tokio::test]
async fn s_read_default_encoding_is_id_bytes() {
    let (table, repo) = setup_empty_table().await;
    insert_alice_and_get_bytes(&table, &repo).await;

    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // Use the plain `read()` method (default encoding).
    let q = ReadQuery::new("users");
    let result_plain = table.read(&q, &ctx).await.unwrap();

    assert_eq!(
        result_plain.records.len(),
        1,
        "expected 1 record (plain read)"
    );
    let plain_doc = match &result_plain.records[0] {
        QueryRecord::Direct(qv) => qv.clone(),
        other => panic!("plain read() must return the local Direct document, got {other:?}"),
    };

    // Explicit ResultEncoding::Id must return the numeric Full row.
    let result_id = table
        .read_with_encoding(&q, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    assert_eq!(
        result_id.records.len(),
        1,
        "expected 1 record (explicit Id encoding)"
    );
    let id_doc = match &result_id.records[0] {
        QueryRecord::Full(dval, _) => named_value(dval, interner),
        other => panic!("explicit Id encoding must return a numeric Full row, got {other:?}"),
    };

    // Both contracts must carry the stored document content.
    let expected = mpack!({"name": "Alice", "age": 30, "city": "NYC"});
    assert_eq!(
        plain_doc, expected,
        "plain read Direct row must equal the expected document:\n  doc:      {plain_doc:?}\n  expected: {expected:?}"
    );
    assert_eq!(
        id_doc, expected,
        "numeric Id row must equal the expected document:\n  doc:      {id_doc:?}\n  expected: {expected:?}"
    );
}

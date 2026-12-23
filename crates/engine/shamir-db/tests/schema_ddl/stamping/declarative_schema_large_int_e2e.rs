//! An integer above `i64::MAX` is stored as a number by every kind of write,
//! and a filter, an order, an index and a unique check read it that way.

use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::val::lit_u64;
use shamir_query_builder::write::{doc, insert, update, upsert, Doc};
use shamir_query_builder::{filter, Query};
use shamir_query_types::filter::{FilterValue, FnCall};
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

use crate::record_names::row_field;
use crate::scope_util::{field_scope, RepoScope};

const DB: &str = "testdb";
const TABLE: &str = "items";

const LOW: u64 = i64::MAX as u64 + 1;
const INSERTED_THEN_SET: u64 = u64::MAX - 3;
const UPSERTED: u64 = u64::MAX - 2;
const UPDATED: u64 = u64::MAX - 1;

async fn setup() -> (ShamirDb, RepoScope) {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db(DB).await.expect("create_db");
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables([TABLE]));
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("create_repo");
    let scope = field_scope(&db, DB, "main", &["k", "n", "stamp"]).await;
    (db, scope)
}

fn number(n: u64) -> DVal {
    i64::try_from(n).map_or(DVal::Uint(n), DVal::Int)
}

fn row(key: &str, n: u64) -> Doc {
    doc()
        .set_dval("k", DVal::String(key.into()))
        .set_dval("n", number(n))
}

async fn run(db: &ShamirDb, scope: &RepoScope, add: impl FnOnce(&mut Batch)) -> Result<(), String> {
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    add(&mut b);
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

async fn insert_row(db: &ShamirDb, scope: &RepoScope, record: Doc) -> Result<(), String> {
    run(db, scope, |b| {
        b.try_insert("ins", insert(TABLE).row(record), scope.resolver.as_ref())
            .expect("insert builds");
    })
    .await
}

async fn upsert_row(db: &ShamirDb, scope: &RepoScope, key: Doc, value: Doc) -> Result<(), String> {
    run(db, scope, |b| {
        let op = upsert(TABLE)
            .scoped(scope.resolver.clone())
            .key(key)
            .value(value);
        b.try_upsert("ups", op).expect("upsert builds");
    })
    .await
}

/// Set `n` of the rows whose `k` is `key`.
async fn update_number(db: &ShamirDb, scope: &RepoScope, key: &str, n: u64) -> Result<(), String> {
    let matching = filter::eq(scope.resolver.as_ref(), "k", key).expect("filter lowers");
    run(db, scope, |b| {
        let op = update(TABLE)
            .scoped(scope.resolver.clone())
            .where_(matching)
            .set(doc().set_dval("n", number(n)));
        b.try_update("upd", op).expect("update builds");
    })
    .await
}

async fn rows(db: &ShamirDb, scope: &RepoScope, query: Query) -> Vec<QueryRecord> {
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.try_query("q", query).expect("query builds");
    let response = db
        .execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("read");
    response.results[&OpSlot(0)].records.clone()
}

/// `(k, n)` of the matched rows, in the order returned.
async fn pairs(db: &ShamirDb, scope: &RepoScope, query: Query) -> Vec<(QueryValue, QueryValue)> {
    let field = |name: &str| scope.resolver.field(name).expect("field id");
    rows(db, scope, query)
        .await
        .iter()
        .map(|record| {
            (
                row_field(record, field("k")).expect("k"),
                row_field(record, field("n")).expect("n"),
            )
        })
        .collect()
}

fn table(scope: &RepoScope) -> Query {
    Query::from(TABLE).with_scope(scope.resolver.clone())
}

fn expected(rows: &[(&str, u64)]) -> Vec<(QueryValue, QueryValue)> {
    rows.iter()
        .map(|(key, n)| (QueryValue::Str((*key).into()), QueryValue::from(*n)))
        .collect()
}

/// One row per kind of write, each holding a number above `i64::MAX`.
async fn write_every_kind(db: &ShamirDb, scope: &RepoScope) {
    insert_row(db, scope, row("e", LOW)).await.expect("insert");

    insert_row(db, scope, row("i", u64::MAX))
        .await
        .expect("insert");
    let key = doc().set_dval("k", DVal::String("i".into()));
    upsert_row(db, scope, key, row("i", INSERTED_THEN_SET))
        .await
        .expect("upsert of an existing row");

    insert_row(db, scope, row("u", 1)).await.expect("insert");
    update_number(db, scope, "u", UPDATED)
        .await
        .expect("update");
    let key = doc().set_dval("n", number(UPDATED));
    upsert_row(db, scope, key, row("u2", UPDATED))
        .await
        .expect("upsert keyed by the number");

    let key = doc().set_dval("k", DVal::String("s".into()));
    upsert_row(db, scope, key, row("s", UPSERTED))
        .await
        .expect("upsert of a new row");
}

async fn assert_read_as_numbers(db: &ShamirDb, scope: &RepoScope) {
    let ordered = expected(&[
        ("e", LOW),
        ("i", INSERTED_THEN_SET),
        ("s", UPSERTED),
        ("u2", UPDATED),
    ]);
    let by_number = table(scope).order_by_asc("n").limit(10);
    assert_eq!(pairs(db, scope, by_number).await, ordered);

    let equal = table(scope).where_eq("n", lit_u64(UPDATED));
    assert_eq!(pairs(db, scope, equal).await, expected(&[("u2", UPDATED)]));
    let member = table(scope).where_in("n", [lit_u64(UPDATED), lit_u64(UPSERTED)]);
    assert_eq!(pairs(db, scope, member).await.len(), 2);
    let range = table(scope)
        .where_gte("n", lit_u64(UPSERTED))
        .where_lte("n", lit_u64(UPDATED));
    assert_eq!(pairs(db, scope, range).await.len(), 2);
}

#[tokio::test]
async fn every_write_stores_a_large_integer_as_a_number() {
    let (db, scope) = setup().await;
    write_every_kind(&db, &scope).await;
    assert_read_as_numbers(&db, &scope).await;
}

#[tokio::test]
async fn indexes_and_the_unique_check_read_the_same_number() {
    let (db, scope) = setup().await;
    let n = || vec!["n".to_string()];
    run(&db, &scope, |b| {
        let op = ddl::create_index("n_sorted", TABLE)
            .sorted_index(scope.resolver.as_ref(), n())
            .expect("sorted index builds");
        b.create_index("sorted", op);
    })
    .await
    .expect("sorted index");
    run(&db, &scope, |b| {
        let op = ddl::create_index("n_unique", TABLE)
            .unique_index(scope.resolver.as_ref(), vec![n()])
            .expect("unique index builds");
        b.create_index("unique", op);
    })
    .await
    .expect("unique index");

    write_every_kind(&db, &scope).await;
    assert_read_as_numbers(&db, &scope).await;

    insert_row(&db, &scope, row("dup", UPDATED))
        .await
        .expect_err("an inserted duplicate of an updated number");
    update_number(&db, &scope, "s", INSERTED_THEN_SET)
        .await
        .expect_err("an update onto an upserted number");
}

/// A row an earlier version stored as text stays text until it is written, and
/// a pattern finds it: numbers match no pattern.
#[tokio::test]
async fn a_row_stored_as_text_is_found_by_pattern_and_rewritten() {
    let (db, scope) = setup().await;
    insert_row(&db, &scope, row("number", UPDATED))
        .await
        .expect("insert");
    let text = doc()
        .set_dval("k", DVal::String("text".into()))
        .set_dval("n", DVal::String(u64::MAX.to_string()));
    insert_row(&db, &scope, text).await.expect("insert");

    let stored_as_text = || table(&scope).regex("n", "^[0-9]{19,20}$");
    assert_eq!(
        pairs(&db, &scope, stored_as_text()).await,
        vec![(
            QueryValue::Str("text".into()),
            QueryValue::Str(u64::MAX.to_string())
        )]
    );

    update_number(&db, &scope, "text", u64::MAX)
        .await
        .expect("rewrite");
    assert!(pairs(&db, &scope, stored_as_text()).await.is_empty());
}

/// A computed default no record can hold is refused by an upsert as by an
/// insert, not stored as text.
#[tokio::test]
async fn a_computed_decimal_default_is_refused_by_insert_and_upsert() {
    let (db, scope) = setup().await;
    let absolute = FilterValue::FnCall {
        call: FnCall::Complex {
            name: "math/abs".into(),
            args: vec![FilterValue::Int(-5)],
        },
    };
    let rule = ddl::field(["stamp"])
        .any()
        .default(absolute)
        .build(scope.resolver.as_ref())
        .expect("build rule");
    run(&db, &scope, |b| {
        b.set_table_schema("ss", ddl::set_table_schema(TABLE).rules(vec![rule]));
    })
    .await
    .expect("set rules");

    insert_row(&db, &scope, row("i", 1))
        .await
        .expect_err("insert");
    let key = doc().set_dval("k", DVal::String("s".into()));
    upsert_row(&db, &scope, key, row("s", 1))
        .await
        .expect_err("upsert");
}

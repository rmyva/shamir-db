//! End-to-end tests for the built-in function library (`shamir-funclib`)
//! exercised through the public `ShamirDb::execute` wire path — the exact
//! wire batch format a TCP/WS client sends.
//!
//! Covers the three application points wired into the engine:
//! 1. **Computed values on write** — a field whose value is `{ "$fn": ... }`
//!    is evaluated at insert time and the result is persisted.
//! 2. **Filtering** — a `WHERE` comparison whose value is a `$fn` call is
//!    evaluated per record.
//! 3. **Aggregation** — a `GROUP BY` with a library aggregate
//!    (`SelectItem::AggregateFn`, e.g. `median`).
//!
//! # Migration note
//!
//! Read/write batches are constructed with `shamir_query_builder`. The admin
//! `create_repo` setup batch remains as raw `mpack!` because `create_repo` is
//! an admin op with no builder coverage.

use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::val::{col, func, lit};
use shamir_query_builder::write::insert;
use shamir_query_builder::{select, Query};
use shamir_query_types::read::OpSlot;

use crate::scope_util::{field_scope, RepoScope};

/// The dictionary resolver and wire scope of the seeded `users` table.
async fn users_scope(shamir: &ShamirDb) -> RepoScope {
    field_scope(
        shamir,
        "testdb",
        "main",
        &["name", "city", "age", "email", "email_norm"],
    )
    .await
}

/// In-memory ShamirDb with db "testdb", repo "main", table "users".
async fn setup() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(0);
    b.create_repo(
        "repo",
        ddl::create_repo("main")
            .engine("in_memory")
            .tables(["users"]),
    );
    shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    shamir
}

/// Insert four users, each with a computed `email_norm = strings/lower(email)`.
async fn seed_users(shamir: &ShamirDb) -> RepoScope {
    let scope = users_scope(shamir).await;
    let mut batch = Batch::named("seed");
    batch.id(1);
    batch.scopes([scope.scope.clone()]);
    batch
        .try_insert(
            "ins",
            insert("users").rows([
                doc! {
                    "name" => "alice",
                    "city" => "NYC",
                    "age" => 30,
                    "email" => "A@X.COM",
                    "email_norm" => func(
                        "strings/lower",
                        [col(scope.resolver.as_ref(), "email").unwrap()],
                    ),
                },
                doc! {
                    "name" => "bob",
                    "city" => "LA",
                    "age" => 25,
                    "email" => "B@X.COM",
                    "email_norm" => func(
                        "strings/lower",
                        [col(scope.resolver.as_ref(), "email").unwrap()],
                    ),
                },
                doc! {
                    "name" => "carol",
                    "city" => "NYC",
                    "age" => 35,
                    "email" => "C@X.COM",
                    "email_norm" => func(
                        "strings/lower",
                        [col(scope.resolver.as_ref(), "email").unwrap()],
                    ),
                },
                doc! {
                    "name" => "dave",
                    "city" => "LA",
                    "age" => 25,
                    "email" => "D@X.COM",
                    "email_norm" => func(
                        "strings/lower",
                        [col(scope.resolver.as_ref(), "email").unwrap()],
                    ),
                },
            ]),
            scope.resolver.as_ref(),
        )
        .unwrap();
    let insert_batch = batch
        .to_request_via_msgpack()
        .expect("batch request encoding");
    shamir.execute("testdb", &insert_batch).await.unwrap();
    scope
}

/// 1. Computed value on write — the persisted `email_norm` is the lowercased
///    email, proven by an independent Read (not just the insert echo).
#[tokio::test]
async fn e2e_computed_value_persisted_on_insert() {
    let shamir = setup().await;
    let scope = seed_users(&shamir).await;

    let mut batch = Batch::new();
    batch.id(2);
    batch.scopes([scope.scope.clone()]);
    batch
        .try_query(
            "all",
            Query::from("users")
                .with_scope(scope.resolver.clone())
                .where_eq("name", "alice"),
        )
        .unwrap();
    let read = batch
        .to_request_via_msgpack()
        .expect("batch request encoding");

    let resp = shamir.execute("testdb", &read).await.unwrap();
    let recs = &resp.results[&OpSlot(0)].records;
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].get_value_str("email"), Some("A@X.COM"));
    assert_eq!(recs[0].get_value_str("email_norm"), Some("a@x.com"));
}

/// 2. Filtering — `WHERE name == strings/lower("ALICE")` selects exactly the
///    row whose name equals the computed `"alice"`.
#[tokio::test]
async fn e2e_filter_with_fn_call() {
    let shamir = setup().await;
    let scope = seed_users(&shamir).await;

    let mut batch = Batch::new();
    batch.id(3);
    batch.scopes([scope.scope.clone()]);
    batch
        .try_query(
            "match",
            Query::from("users")
                .with_scope(scope.resolver.clone())
                .where_eq("name", func("strings/lower", [lit("ALICE")])),
        )
        .unwrap();
    let read = batch
        .to_request_via_msgpack()
        .expect("batch request encoding");

    let resp = shamir.execute("testdb", &read).await.unwrap();
    let recs = &resp.results[&OpSlot(0)].records;
    assert_eq!(recs.len(), 1, "only alice matches lower(\"ALICE\")");
    assert_eq!(recs[0].get_value_str("name"), Some("alice"));
}

/// 3. Aggregation — `SELECT city, median(age) GROUP BY city` runs the funclib
///    `median` aggregator per group.
#[tokio::test]
async fn e2e_group_by_library_aggregate() {
    let shamir = setup().await;
    let scope = seed_users(&shamir).await;

    let mut batch = Batch::new();
    batch.id(4);
    batch.scopes([scope.scope.clone()]);
    batch
        .try_query(
            "byCity",
            Query::from("users")
                .with_scope(scope.resolver.clone())
                .select([
                    select::field(scope.resolver.as_ref(), "city").unwrap(),
                    select::agg_fn(scope.resolver.as_ref(), "median", "age", 1).unwrap(),
                ])
                .group_by("city"),
        )
        .unwrap();
    let read = batch
        .to_request_via_msgpack()
        .expect("batch request encoding");

    let resp = shamir.execute("testdb", &read).await.unwrap();
    let groups = &resp.results[&OpSlot(0)].records;
    assert_eq!(groups.len(), 2);

    // Groups are emitted in alphabetical key order: LA, then NYC.
    assert_eq!(groups[0].get_value_str("city"), Some("LA"));
    assert_eq!(groups[0].get_value_i64("med_age"), Some(25)); // [25, 25]
    assert_eq!(groups[1].get_value_str("city"), Some("NYC"));
    assert_eq!(groups[1].get_value_i64("med_age"), Some(30)); // lower-median of [30, 35]
}

/// 4. Scalar function in the SELECT projection — `SELECT name,
///    strings/upper(name) AS up` evaluates per row.
#[tokio::test]
async fn e2e_select_scalar_function() {
    let shamir = setup().await;
    let scope = seed_users(&shamir).await;

    let mut batch = Batch::new();
    batch.id(5);
    batch.scopes([scope.scope.clone()]);
    batch
        .try_query(
            "rows",
            Query::from("users")
                .with_scope(scope.resolver.clone())
                .select([
                    select::field(scope.resolver.as_ref(), "name").unwrap(),
                    select::func(
                        "strings/upper",
                        [col(scope.resolver.as_ref(), "name").unwrap()],
                        1,
                    ),
                ])
                .where_eq("name", "alice"),
        )
        .unwrap();
    let read = batch
        .to_request_via_msgpack()
        .expect("batch request encoding");

    let resp = shamir.execute("testdb", &read).await.unwrap();
    let recs = &resp.results[&OpSlot(0)].records;
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].get_value_str("name"), Some("alice"));
    assert_eq!(recs[0].get_value_str("up"), Some("ALICE"));
}

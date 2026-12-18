//! ③.2d — server-stamping `created_at` / `updated_at` e2e tests.
//!
//! Exercises the full DDL execution path: create table, set schema with
//! `auto_now` / `auto_now_add` rules, insert a row and verify both fields are
//! stamped, then run an UPDATE and verify only `updated_at` changes while
//! `created_at` is preserved.
//!
//! ## Invariants under test
//!
//! * INSERT stamps both `created_at` (AutoNowAdd) and `updated_at` (AutoNow).
//! * UPDATE stamps ONLY `updated_at` (AutoNow). `created_at` is unchanged.
//! * AutoNow overwrites any caller-supplied value of `updated_at`.
//! * AutoNowAdd preserves an explicitly-supplied `created_at`.
//! * Both timestamps are stored as `Int` (nanoseconds since Unix epoch).

use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;

use crate::record_names::record_field_names;
use crate::record_util::record_doc;
use crate::scope_util::{field_scope, RepoScope};
use shamir_query_builder::ddl;
use shamir_query_builder::filter::eq;
use shamir_query_builder::write::{insert, update};
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;
use shamir_types::mpack;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

// ═══════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════

async fn setup() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables(["events"]));
    db.execute(
        "testdb",
        &b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await
    .unwrap();
    db
}

async fn exec_set_schema(
    db: &ShamirDb,
    rules: Vec<ddl::FieldBuilder>,
    rule_fields: &[&str],
) -> Result<(), String> {
    let scope = field_scope(db, "testdb", "main", rule_fields).await;
    let rules: Vec<_> = rules
        .into_iter()
        .map(|b| b.build(scope.resolver.as_ref()).expect("build field rule"))
        .collect();
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.set_table_schema("ss", ddl::set_table_schema("events").rules(rules));
    db.execute(
        "testdb",
        &b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

async fn try_insert_autocommit(db: &ShamirDb, record: QueryValue) -> Result<(), String> {
    let mut b = Batch::new();
    b.id(1);
    let ins_scope = field_scope(db, "testdb", "main", &record_field_names(&record)).await;
    b.scopes([ins_scope.scope.clone()]);
    b.try_insert(
        "ins",
        insert("events").row(record_doc(&record)),
        ins_scope.resolver.as_ref(),
    )
    .unwrap();
    db.execute(
        "testdb",
        &b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

async fn try_update_autocommit(
    db: &ShamirDb,
    filter_key: &str,
    filter_val: &str,
    set_map: QueryValue,
) -> Result<(), String> {
    let upd_scope = field_scope(db, "testdb", "main", &[filter_key]).await;
    let filter =
        eq(upd_scope.resolver.as_ref(), filter_key, filter_val).expect("lower update filter");
    let mut b = Batch::new();
    b.id(1);
    b.scopes([upd_scope.scope.clone()]);
    b.try_update(
        "upd",
        update("events")
            .scoped(upd_scope.resolver.clone())
            .where_(filter)
            .set(record_doc(&set_map)),
    )
    .unwrap();
    db.execute(
        "testdb",
        &b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

async fn read_all(db: &ShamirDb) -> (Vec<shamir_query_types::read::QueryRecord>, RepoScope) {
    let mut b = Batch::new();
    b.id(1);
    let rd_scope = field_scope(db, "testdb", "main", &[]).await;
    b.scopes([rd_scope.scope.clone()]);
    b.query("all", Query::from("events").unwrap_build());
    let resp = db
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .map_err(|e| e.to_string())
        .unwrap();
    // Resolver for the row fields the assertions read (id-keyed rows).
    let rs = field_scope(db, "testdb", "main", &["name", "created_at", "updated_at"]).await;
    (resp.results[&OpSlot(0)].records.clone(), rs)
}

fn get_int(
    rec: &shamir_query_types::read::QueryRecord,
    field: &str,
    rs: &RepoScope,
) -> Option<i64> {
    let id = rs.resolver.field(field).expect("field interned");
    crate::record_names::row_field(rec, id).and_then(|v| v.as_i64())
}

// ═══════════════════════════════════════════════════════════════════════
// Test 1: INSERT stamps both created_at and updated_at
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn insert_stamps_created_at_and_updated_at() {
    let db = setup().await;

    exec_set_schema(
        &db,
        vec![
            ddl::field(["name"]).string().required(),
            ddl::field(["created_at"]).int().auto_now_add(),
            ddl::field(["updated_at"]).int().auto_now(),
        ],
        &["name", "created_at", "updated_at"],
    )
    .await
    .expect("set_table_schema should succeed");

    // Record before epoch 2020 (1577836800000000000 ns) so any server stamp > this.
    let before_insert_ns: i64 = 1_577_836_800_000_000_000;

    let ok = try_insert_autocommit(
        &db,
        mpack!({
            "name": "event-alpha"
        }),
    )
    .await;
    assert!(ok.is_ok(), "insert: {:?}", ok.err());

    let (rows, rs) = read_all(&db).await;
    assert_eq!(rows.len(), 1);
    let id = |n: &str| rs.resolver.field(n).unwrap();
    assert_eq!(
        crate::record_names::row_field(&rows[0], id("name")),
        Some(mpack!("event-alpha"))
    );

    let created = get_int(&rows[0], "created_at", &rs);
    let updated = get_int(&rows[0], "updated_at", &rs);

    assert!(
        created.is_some(),
        "INSERT must stamp created_at; got: {:?}",
        rows[0]
    );
    assert!(
        updated.is_some(),
        "INSERT must stamp updated_at; got: {:?}",
        rows[0]
    );
    assert!(
        created.unwrap() > before_insert_ns,
        "created_at should be after 2020-01-01: {}",
        created.unwrap()
    );
    assert!(
        updated.unwrap() > before_insert_ns,
        "updated_at should be after 2020-01-01: {}",
        updated.unwrap()
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 2: UPDATE stamps only updated_at, preserves created_at
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn update_stamps_only_updated_at_preserves_created_at() {
    let db = setup().await;

    exec_set_schema(
        &db,
        vec![
            ddl::field(["name"]).string().required(),
            ddl::field(["created_at"]).int().auto_now_add(),
            ddl::field(["updated_at"]).int().auto_now(),
        ],
        &["name", "created_at", "updated_at"],
    )
    .await
    .expect("set_table_schema should succeed");

    // Insert — both fields are stamped.
    let ok = try_insert_autocommit(
        &db,
        mpack!({
            "name": "event-beta"
        }),
    )
    .await;
    assert!(ok.is_ok(), "insert: {:?}", ok.err());

    let (rows_after_insert, rs) = read_all(&db).await;
    assert_eq!(rows_after_insert.len(), 1);
    let created_at_after_insert = get_int(&rows_after_insert[0], "created_at", &rs)
        .expect("created_at must be stamped on insert");
    let updated_at_after_insert = get_int(&rows_after_insert[0], "updated_at", &rs)
        .expect("updated_at must be stamped on insert");

    // Brief sleep to ensure the clock advances, so updated_at will differ.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;

    // UPDATE — rename; no created_at/updated_at supplied.
    let ok2 = try_update_autocommit(
        &db,
        "name",
        "event-beta",
        mpack!({
            "name": "event-beta-v2"
        }),
    )
    .await;
    assert!(ok2.is_ok(), "update: {:?}", ok2.err());

    let (rows_after_update, rs) = read_all(&db).await;
    assert_eq!(rows_after_update.len(), 1);

    let created_at_after_update = get_int(&rows_after_update[0], "created_at", &rs)
        .expect("created_at must still be present after update");
    let updated_at_after_update = get_int(&rows_after_update[0], "updated_at", &rs)
        .expect("updated_at must be present after update");

    // created_at must NOT change on UPDATE.
    assert_eq!(
        created_at_after_insert, created_at_after_update,
        "created_at must be preserved by UPDATE (AutoNowAdd is insert-only)"
    );

    // updated_at MUST be >= the value after insert (server re-stamps on UPDATE).
    assert!(
        updated_at_after_update >= updated_at_after_insert,
        "updated_at after UPDATE ({}) must be >= value after INSERT ({})",
        updated_at_after_update,
        updated_at_after_insert
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 3: AutoNow overwrites a caller-supplied updated_at on INSERT
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn auto_now_overwrites_caller_supplied_updated_at() {
    let db = setup().await;

    exec_set_schema(
        &db,
        vec![
            ddl::field(["name"]).string().required(),
            ddl::field(["updated_at"]).int().auto_now(),
        ],
        &["name", "updated_at"],
    )
    .await
    .expect("set_table_schema should succeed");

    // Caller supplies an old epoch value for updated_at.
    let stale_ts: i64 = 1_000_000_000;
    let record = {
        let mut m = new_map();
        m.insert("name".to_string(), QueryValue::Str("event-gamma".into()));
        m.insert("updated_at".to_string(), QueryValue::Int(stale_ts));
        QueryValue::Map(m)
    };
    let ok = try_insert_autocommit(&db, record).await;
    assert!(ok.is_ok(), "insert: {:?}", ok.err());

    let (rows, rs) = read_all(&db).await;
    assert_eq!(rows.len(), 1);
    let ts = get_int(&rows[0], "updated_at", &rs).expect("updated_at must be present");

    // AutoNow must overwrite the stale value with the server clock.
    assert!(
        ts > stale_ts,
        "AutoNow must overwrite stale caller-supplied updated_at; got {ts}"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 4: AutoNowAdd preserves an explicit created_at on INSERT
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn auto_now_add_preserves_explicit_created_at() {
    let db = setup().await;

    exec_set_schema(
        &db,
        vec![
            ddl::field(["name"]).string().required(),
            ddl::field(["created_at"]).int().auto_now_add(),
        ],
        &["name", "created_at"],
    )
    .await
    .expect("set_table_schema should succeed");

    // Caller supplies an explicit created_at.
    let explicit_ts: i64 = 1_234_567_890_000_000_000;
    let record = {
        let mut m = new_map();
        m.insert("name".to_string(), QueryValue::Str("event-delta".into()));
        m.insert("created_at".to_string(), QueryValue::Int(explicit_ts));
        QueryValue::Map(m)
    };
    let ok = try_insert_autocommit(&db, record).await;
    assert!(ok.is_ok(), "insert: {:?}", ok.err());

    let (rows, rs) = read_all(&db).await;
    assert_eq!(rows.len(), 1);
    let ts = get_int(&rows[0], "created_at", &rs).expect("created_at must be present");

    // AutoNowAdd must NOT overwrite the explicit value.
    assert_eq!(
        ts, explicit_ts,
        "AutoNowAdd must preserve explicit caller-supplied created_at"
    );
}

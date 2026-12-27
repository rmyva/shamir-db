use std::sync::Arc;

use shamir_db::access::{principal64_from_username, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::tx::apply_replicated::ApplyRejectReason;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    create_index, drop_subscription, repl_scope, replication_profile, subscription,
};
use shamir_query_builder::filter::eq;
use shamir_query_builder::query::Query;
use shamir_query_builder::response::BatchResponseExt;
use shamir_query_builder::select::count_all;
use shamir_query_builder::write::{delete, doc, insert, update, Doc};
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_query_types::batch::{BatchResponse, TransactionStatus};
use shamir_query_types::read::{FieldId, OutputSlot, QueryRecord, QueryResult};
use shamir_query_types::write::DVal;
use shamir_types::codecs::interned::inner_value_to_query_value;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use tokio_util::sync::CancellationToken;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::test_support::field_scope;
use crate::replication::follower_loop::{run_follower_loop, FollowerLoopConfig};
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;
use crate::replication::supervisor::{ReplSourceFactory, Subscription, SubscriptionSupervisor};

#[derive(Clone, Copy)]
enum Write {
    InsertOne,
    InsertMulti,
    Update,
    Delete,
    TwoTables,
}

#[derive(Clone, Copy)]
enum Read {
    PointGet,
    FullScan,
    Filter,
    Projection,
    Count,
}

fn owner() -> Actor {
    Actor::User(principal64_from_username("alice"))
}

async fn build_db(tables: &[&str], indexed: bool) -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("init memory database");
    db.create_db_as("app", owner()).await.expect("create_db");
    let mut config = RepoConfig::new("main", BoxRepoFactory::in_memory());
    for table in tables {
        let table = TableConfig::new(*table);
        config = config.add_table(if indexed { table.with_indexes() } else { table });
    }
    db.add_repo_as("app", config, owner())
        .await
        .expect("add repo");
    db
}

fn row(label: &str, value: i64) -> QueryValue {
    let mut map = new_map();
    map.insert("label".to_string(), QueryValue::from(label));
    map.insert("v".to_string(), QueryValue::from(value));
    QueryValue::Map(map)
}

fn row_doc(label: &str, value: i64) -> Doc {
    doc().set("label", label).unwrap().set("v", value).unwrap()
}

async fn execute(db: &ShamirDb, batch: &Batch) -> BatchResponse {
    let response = db
        .execute_as(owner(), "app", &batch.build())
        .await
        .expect("execute batch");
    assert!(!response.results.is_empty(), "{response:?}");
    if let Some(transaction) = response.transaction() {
        assert_eq!(
            transaction.status,
            TransactionStatus::Committed,
            "{response:?}"
        );
    }
    response
}

async fn insert_rows(db: &ShamirDb, table: &str, rows: Vec<Doc>) -> Vec<RecordId> {
    let expected_len = rows.len();
    let mut batch = Batch::new();
    batch.transactional();
    let (resolver, scope) = field_scope(db, "app", "main", &["label", "v"]).await;
    batch.scopes([scope]);
    let handle = batch
        .try_insert("write", insert(table).rows(rows), resolver.as_ref())
        .expect("insert lowers through the dictionary scope");
    let response = execute(db, &batch).await;
    let result = response.result(&handle).expect("insert result");
    assert_eq!(result.records.len(), expected_len);
    record_ids(&result.records)
}

/// Ids of id-keyed write-result rows.
fn record_ids(records: &[QueryRecord]) -> Vec<RecordId> {
    records
        .iter()
        .map(|record| match record {
            QueryRecord::Full(_, id) => id.expect("inserted record id"),
            other => panic!("expected an id-keyed write-result row, got {other:?}"),
        })
        .collect()
}

async fn journal_version(leader: &ShamirDb, events: usize) -> u64 {
    let target = leader
        .current_commit_version("app", "main")
        .await
        .expect("leader version");
    for _ in 0..10_000 {
        let journal = leader
            .read_changelog_from_journal("app", "main", 0, 1000)
            .await
            .expect("leader journal")
            .expect("journal present");
        assert_eq!(journal.gap_at, None);
        if journal.events.len() == events
            && journal.events.last().map(|event| event.commit_version) == Some(target)
        {
            return target;
        }
        tokio::task::yield_now().await;
    }
    panic!("leader journal did not contain {events} events through version {target}");
}

async fn pull_once(leader: &ShamirDb, follower: &ShamirDb) {
    pull_once_result(leader, follower)
        .await
        .expect("bounded follower loop");
}

async fn pull_once_result(leader: &ShamirDb, follower: &ShamirDb) -> Result<(), ReplError> {
    let config = FollowerLoopConfig::new("matrix-follower", "app", "main")
        .with_poll_wait_ms(0)
        .with_max_iterations(1);
    run_follower_loop(
        Arc::new(follower.clone()),
        Arc::new(InProcessReplSource::new(leader.clone())),
        config,
        CancellationToken::new(),
    )
    .await
}

async fn bookmark(db: &ShamirDb) -> u64 {
    db.get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo")
        .replication_bookmark()
        .await
        .expect("bookmark")
}

/// Run a read query whose textual field paths lower through the fixture
/// dictionary scope. The scope is supplied to the builder BEFORE the closure
/// resolves any `select`/`where_eq`: those lower eagerly at call time, and
/// `Query::with_scope` starts a fresh condition accumulator.
async fn read_query(
    db: &ShamirDb,
    repo: &str,
    table: &str,
    refine: impl FnOnce(Query) -> Query,
) -> QueryResult {
    let mut batch = Batch::new();
    let (resolver, scope) = field_scope(db, "app", "main", &["label", "v"]).await;
    batch.scopes([scope]);
    let query = refine(Query::with_repo(repo, table).with_scope(resolver));
    let handle = batch.try_query("read", query).expect("read lowers");
    let response = execute(db, &batch).await;
    let result = response.result(&handle).expect("read result");
    assert!(!result.skipped, "{result:?}");
    assert!(result.corrupt_records.is_empty(), "{result:?}");
    result.clone()
}

/// Compare result rows against expected name-keyed rows (unordered). Wire
/// rows are ID-keyed `Full(DVal::Map)`/item-ordinal `Projection` rows
/// translated via this db's dictionary ids before the shape assertion.
async fn assert_rows(
    db: &ShamirDb,
    result: &QueryResult,
    expected: &[QueryValue],
    projection_columns: &[&str],
) {
    let (resolver, _) = field_scope(db, "app", "main", &["label", "v"]).await;
    let label = resolver.field("label").expect("label interned");
    let v = resolver.field("v").expect("v interned");
    let mut actual: Vec<_> = result
        .records
        .iter()
        .map(|record| named_row(record, label, v, projection_columns))
        .collect();
    assert_eq!(actual.len(), expected.len(), "{result:?}");
    for expected in expected {
        let position = actual
            .iter()
            .position(|actual| actual == expected)
            .unwrap_or_else(|| panic!("missing {expected:?} in {actual:?}"));
        actual.remove(position);
    }
    assert!(actual.is_empty());
}

/// Translate one wire row to name-keyed `QueryValue`: body maps via the
/// dictionary ids, projection rows via item-ordinal output slots.
fn named_row(
    record: &QueryRecord,
    label: FieldId,
    v: FieldId,
    projection_columns: &[&str],
) -> QueryValue {
    let cell = |name: &str, value: Option<&DVal>| {
        dval_query_value(value.unwrap_or_else(|| panic!("row is missing the {name:?} field")))
    };
    match record {
        QueryRecord::Full(DVal::Map(map), _) | QueryRecord::Result(DVal::Map(map), _) => {
            let mut row = new_map();
            row.insert("label".to_string(), cell("label", map.get(&label)));
            row.insert("v".to_string(), cell("v", map.get(&v)));
            QueryValue::Map(row)
        }
        QueryRecord::Projection(slots, _) => {
            let mut row = new_map();
            for (ordinal, name) in projection_columns.iter().enumerate() {
                let slot = OutputSlot(u64::try_from(ordinal).expect("small projection"));
                row.insert((*name).to_string(), cell(name, slots.get(&slot)));
            }
            QueryValue::Map(row)
        }
        other => panic!("unexpected row shape {other:?}"),
    }
}

/// `DVal` cell → `QueryValue` for the scalar shapes these fixtures store.
fn dval_query_value(value: &DVal) -> QueryValue {
    match value {
        DVal::Null => QueryValue::Null,
        DVal::Bool(flag) => QueryValue::from(*flag),
        DVal::Int(int) => QueryValue::from(*int),
        DVal::String(text) => QueryValue::from(text.as_str()),
        other => panic!("row value not representable in fixtures: {other:?}"),
    }
}

async fn assert_read(
    follower: &ShamirDb,
    table_name: &str,
    read: Read,
    ids: &[RecordId],
    expected: &[QueryValue],
    deleted: Option<RecordId>,
) {
    match read {
        Read::PointGet => {
            let repo = follower
                .get_db("app")
                .expect("database")
                .get_repo("main")
                .expect("repo");
            let table = repo.get_table(table_name).await.expect("table");
            assert_eq!(ids.len(), expected.len());
            for (id, expected) in ids.iter().zip(expected) {
                let value = table.get(*id).await.expect("replicated point get");
                let interner = table
                    .interner_for_test()
                    .get()
                    .await
                    .expect("follower interner");
                assert_eq!(
                    inner_value_to_query_value(&value, interner).expect("decode follower names"),
                    *expected,
                );
            }
            if let Some(id) = deleted {
                assert_eq!(table.get_bytes(id).await.expect("deleted point get"), None);
            }
            assert_eq!(
                table
                    .get_bytes(RecordId([0; 16]))
                    .await
                    .expect("missing point get"),
                None,
            );
        }
        Read::FullScan => {
            let result = read_query(follower, "main", table_name, |q| q).await;
            assert_rows(follower, &result, expected, &[]).await;
        }
        Read::Filter => {
            let result =
                read_query(follower, "main", table_name, |q| q.where_eq("v", 20_i64)).await;
            let expected: Vec<_> = expected
                .iter()
                .filter(|row| row.get("v") == Some(&QueryValue::Int(20)))
                .cloned()
                .collect();
            assert_rows(follower, &result, &expected, &[]).await;
            let missing =
                read_query(follower, "main", table_name, |q| q.where_eq("v", -1_i64)).await;
            assert_rows(follower, &missing, &[], &[]).await;
        }
        Read::Projection => {
            let result = read_query(follower, "main", table_name, |q| q.select(["v"])).await;
            let expected: Vec<_> = expected
                .iter()
                .map(|row| {
                    let mut map = new_map();
                    map.insert(
                        "v".to_string(),
                        row.get("v").expect("expected value").clone(),
                    );
                    QueryValue::Map(map)
                })
                .collect();
            assert_rows(follower, &result, &expected, &["v"]).await;
        }
        Read::Count => {
            let result =
                read_query(follower, "main", table_name, |q| q.select([count_all(0)])).await;
            let count = i64::try_from(expected.len()).expect("small fixture");
            let mut map = new_map();
            map.insert("n".to_string(), QueryValue::from(count));
            assert_rows(follower, &result, &[QueryValue::Map(map)], &["n"]).await;
            assert_eq!(
                result
                    .stats
                    .as_ref()
                    .expect("count stats")
                    .index_used
                    .as_deref(),
                Some("__record_counter__"),
            );
        }
    }
}

async fn matrix(write: Write, read: Read) {
    let leader = build_db(&["items", "other"], false).await;
    let follower = build_db(&["items", "other"], false).await;
    let (ids, expected, deleted, events) = match write {
        Write::InsertOne => {
            let expected = vec![row("one", 20)];
            (
                insert_rows(&leader, "items", vec![row_doc("one", 20)]).await,
                expected,
                None,
                1,
            )
        }
        Write::InsertMulti => {
            let expected = vec![row("one", 10), row("two", 20), row("three", 30)];
            let docs = vec![row_doc("one", 10), row_doc("two", 20), row_doc("three", 30)];
            (insert_rows(&leader, "items", docs).await, expected, None, 1)
        }
        Write::Update => {
            let ids = insert_rows(
                &leader,
                "items",
                vec![row_doc("one", 10), row_doc("two", 30)],
            )
            .await;
            let mut batch = Batch::new();
            batch.transactional();
            let (resolver, scope) = field_scope(&leader, "app", "main", &["label", "v"]).await;
            batch.scopes([scope]);
            batch
                .try_update(
                    "write",
                    update("items")
                        .scoped(resolver.clone())
                        .where_(eq(resolver.as_ref(), "label", "one").expect("filter lowers"))
                        .set(doc().set("v", 20).unwrap()),
                )
                .expect("build update");
            execute(&leader, &batch).await;
            (ids, vec![row("one", 20), row("two", 30)], None, 2)
        }
        Write::Delete => {
            let ids = insert_rows(
                &leader,
                "items",
                vec![row_doc("one", 10), row_doc("two", 20)],
            )
            .await;
            let mut batch = Batch::new();
            batch.transactional();
            let (resolver, scope) = field_scope(&leader, "app", "main", &["label", "v"]).await;
            batch.scopes([scope]);
            batch
                .try_delete(
                    "write",
                    delete("items")
                        .where_(eq(resolver.as_ref(), "label", "one").expect("filter lowers")),
                )
                .expect("build delete");
            execute(&leader, &batch).await;
            (vec![ids[1]], vec![row("two", 20)], Some(ids[0]), 2)
        }
        Write::TwoTables => {
            let mut batch = Batch::new();
            batch.transactional();
            let (resolver, scope) = field_scope(&leader, "app", "main", &["label", "v"]).await;
            batch.scopes([scope]);
            let items_handle = batch
                .try_insert(
                    "items",
                    insert("items").rows([row_doc("one", 20)]),
                    resolver.as_ref(),
                )
                .expect("items lowers");
            let _other_handle = batch
                .try_insert(
                    "other",
                    insert("other").rows([row_doc("other", 20)]),
                    resolver.as_ref(),
                )
                .expect("other lowers");
            let response = execute(&leader, &batch).await;
            let journal = journal_version(&leader, 1).await;
            assert!(journal > 0);
            let ids = record_ids(&response.result(&items_handle).expect("items").records);
            (ids, vec![row("one", 20)], None, 1)
        }
    };
    assert_read(&leader, "items", Read::PointGet, &ids, &expected, deleted).await;
    let leader_scan = read_query(&leader, "main", "items", |q| q).await;
    assert_rows(&leader, &leader_scan, &expected, &[]).await;
    let target = journal_version(&leader, events).await;
    pull_once(&leader, &follower).await;
    assert_eq!(bookmark(&follower).await, target);
    assert_read(&follower, "items", read, &ids, &expected, deleted).await;
    if matches!(read, Read::Filter) && matches!(write, Write::Update | Write::Delete) {
        let old_value = read_query(&follower, "main", "items", |q| q.where_eq("v", 10_i64)).await;
        assert_rows(&follower, &old_value, &[], &[]).await;
    }
    if matches!(write, Write::TwoTables) {
        let journal = leader
            .read_changelog_from_journal("app", "main", 0, 1000)
            .await
            .expect("journal")
            .expect("journal present");
        assert_eq!(journal.events.len(), 1);
        assert_eq!(journal.events[0].changes.len(), 2);
        let other_ids: Vec<_> = journal.events[0]
            .changes
            .iter()
            .filter(|change| change.table == "other")
            .map(|change| RecordId::try_from_bytes(&change.key).expect("record key"))
            .collect();
        assert_eq!(other_ids.len(), 1);
        let other_scan = read_query(&leader, "main", "other", |q| q).await;
        assert_rows(&leader, &other_scan, &[row("other", 20)], &[]).await;
        assert_read(
            &follower,
            "other",
            read,
            &other_ids,
            &[row("other", 20)],
            None,
        )
        .await;
    }
}

#[tokio::test]
async fn matrix_insert_one_point_get() {
    matrix(Write::InsertOne, Read::PointGet).await;
}

#[tokio::test]
async fn matrix_insert_one_full_scan() {
    matrix(Write::InsertOne, Read::FullScan).await;
}

#[tokio::test]
async fn matrix_insert_one_filter() {
    matrix(Write::InsertOne, Read::Filter).await;
}

#[tokio::test]
async fn matrix_insert_one_projection() {
    matrix(Write::InsertOne, Read::Projection).await;
}

#[tokio::test]
async fn matrix_insert_one_count() {
    matrix(Write::InsertOne, Read::Count).await;
}

#[tokio::test]
async fn matrix_insert_multi_point_get() {
    matrix(Write::InsertMulti, Read::PointGet).await;
}

#[tokio::test]
async fn matrix_insert_multi_full_scan() {
    matrix(Write::InsertMulti, Read::FullScan).await;
}

#[tokio::test]
async fn matrix_insert_multi_filter() {
    matrix(Write::InsertMulti, Read::Filter).await;
}

#[tokio::test]
async fn matrix_insert_multi_projection() {
    matrix(Write::InsertMulti, Read::Projection).await;
}

#[tokio::test]
async fn matrix_insert_multi_count() {
    matrix(Write::InsertMulti, Read::Count).await;
}

#[tokio::test]
async fn matrix_update_point_get() {
    matrix(Write::Update, Read::PointGet).await;
}

#[tokio::test]
async fn matrix_update_full_scan() {
    matrix(Write::Update, Read::FullScan).await;
}

#[tokio::test]
async fn matrix_update_filter() {
    matrix(Write::Update, Read::Filter).await;
}

#[tokio::test]
async fn matrix_update_projection() {
    matrix(Write::Update, Read::Projection).await;
}

#[tokio::test]
async fn matrix_update_count() {
    matrix(Write::Update, Read::Count).await;
}

#[tokio::test]
async fn matrix_delete_point_get() {
    matrix(Write::Delete, Read::PointGet).await;
}

#[tokio::test]
async fn matrix_delete_full_scan() {
    matrix(Write::Delete, Read::FullScan).await;
}

#[tokio::test]
async fn matrix_delete_filter() {
    matrix(Write::Delete, Read::Filter).await;
}

#[tokio::test]
async fn matrix_delete_projection() {
    matrix(Write::Delete, Read::Projection).await;
}

#[tokio::test]
async fn matrix_delete_count() {
    matrix(Write::Delete, Read::Count).await;
}

#[tokio::test]
async fn matrix_two_tables_point_get() {
    matrix(Write::TwoTables, Read::PointGet).await;
}

#[tokio::test]
async fn matrix_two_tables_full_scan() {
    matrix(Write::TwoTables, Read::FullScan).await;
}

#[tokio::test]
async fn matrix_two_tables_filter() {
    matrix(Write::TwoTables, Read::Filter).await;
}

#[tokio::test]
async fn matrix_two_tables_projection() {
    matrix(Write::TwoTables, Read::Projection).await;
}

#[tokio::test]
async fn matrix_two_tables_count() {
    matrix(Write::TwoTables, Read::Count).await;
}

#[tokio::test(start_paused = true)]
async fn matrix_unknown_table_bookmark() {
    let leader = build_db(&["items", "unknown"], false).await;
    let follower = build_db(&["items"], false).await;
    insert_rows(&leader, "unknown", vec![row_doc("unknown", 20)]).await;
    let rejected_version = leader
        .current_commit_version("app", "main")
        .await
        .expect("unknown table commit version");
    insert_rows(&leader, "items", vec![row_doc("later", 20)]).await;
    journal_version(&leader, 2).await;
    let error = pull_once_result(&leader, &follower)
        .await
        .expect_err("unknown table must stop replication");
    assert!(
        matches!(
            error,
            ReplError::ApplyRejected {
                leader_version,
                reason: ApplyRejectReason::UnknownTable { .. },
            } if leader_version == rejected_version
        ),
        "unexpected error: {error:?}"
    );
    assert_eq!(bookmark(&follower).await, 0);
    let repo = follower
        .get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo");
    assert!(!repo.has_table("unknown"));
    let result = read_query(&follower, "main", "items", |q| q).await;
    assert_rows(&follower, &result, &[], &[]).await;
    let journal = follower
        .read_changelog_from_journal("app", "main", 0, 1000)
        .await
        .expect("follower journal")
        .expect("journal present");
    assert!(journal.events.is_empty());
}

#[tokio::test(start_paused = true)]
async fn matrix_secondary_index_lookup() {
    let leader = build_db(&["items"], true).await;
    let follower = build_db(&["items"], true).await;
    let mut name_ids = Vec::new();
    for db in [&leader, &follower] {
        let repo = db
            .get_db("app")
            .expect("database")
            .get_repo("main")
            .expect("repo");
        let table = repo.get_table("items").await.expect("table");
        let interner = table.interner_for_test().get().await.expect("interner");
        for field in ["label", "v", "by_v"] {
            interner
                .touch_ind(field)
                .expect("intern index fixture field");
        }
        let mut batch = Batch::new();
        let (resolver, scope) = field_scope(db, "app", "main", &["v"]).await;
        batch.scopes([scope]);
        let index = create_index("by_v", "items")
            .repo("main")
            .field("v")
            .build(&*resolver)
            .expect("index");
        batch.create_index("index", index);
        execute(db, &batch).await;
        let interner = table
            .interner_for_test()
            .get()
            .await
            .expect("post-DDL interner");
        let pairs: Vec<_> = ["label", "v", "by_v"]
            .into_iter()
            .map(|name| {
                let id = interner.get_ind(name).expect("post-DDL name id").id();
                (name, id)
            })
            .collect();
        name_ids.push(pairs);
    }
    assert_eq!(name_ids.len(), 2);
    assert_eq!(name_ids[0], name_ids[1], "post-DDL dictionaries must align");
    let ids = insert_rows(&leader, "items", vec![row_doc("indexed", 20)]).await;
    let target = journal_version(&leader, 1).await;
    let error = pull_once_result(&leader, &follower)
        .await
        .expect_err("indexed table must stop replication");
    assert!(
        matches!(
            error,
            ReplError::ApplyRejected {
                leader_version,
                reason: ApplyRejectReason::IndexedTable { .. },
            } if leader_version == target
        ),
        "unexpected error: {error:?}"
    );
    let applied = bookmark(&follower).await;
    assert_eq!(applied, 0);
    let repo = follower
        .get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo");
    let table = repo.get_table("items").await.expect("table");
    assert_eq!(table.get_bytes(ids[0]).await.expect("refused row"), None);
    let refused_read = read_query(&follower, "main", "items", |q| q).await;
    assert_rows(&follower, &refused_read, &[], &[]).await;
}

#[tokio::test]
async fn matrix_preinterned_field_leader_names() {
    let leader = build_db(&["items"], false).await;
    let follower = build_db(&["items"], false).await;
    let repo = follower
        .get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo");
    let table = repo.get_table("items").await.expect("table");
    let interner = table.interner_for_test().get().await.expect("interner");
    let collision = interner
        .touch_ind("follower_only")
        .expect("preintern field")
        .key()
        .id();
    assert_eq!(collision, 1);
    let expected = row("leader", 20);
    let ids = insert_rows(&leader, "items", vec![row_doc("leader", 20)]).await;
    let leader_repo = leader
        .get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo");
    let leader_table = leader_repo.get_table("items").await.expect("table");
    let leader_interner = leader_table
        .interner_for_test()
        .get()
        .await
        .expect("leader interner");
    assert!(
        ["label", "v"].iter().any(|field| {
            let id = leader_interner.get_ind(field).expect("leader field id");
            id.id() == collision
        }),
        "preinterned follower field must collide with a leader field",
    );
    let target = journal_version(&leader, 1).await;
    pull_once(&leader, &follower).await;
    assert_eq!(bookmark(&follower).await, target);
    assert_read(
        &follower,
        "items",
        Read::PointGet,
        &ids,
        std::slice::from_ref(&expected),
        None,
    )
    .await;
    let result = read_query(&follower, "main", "items", |q| q).await;
    assert_rows(&follower, &result, &[expected], &[]).await;
    assert_eq!(result.records[0].as_value().get("follower_only"), None);
}

// ---------------------------------------------------------------------------
// S5c-X round 3 (P1-B) — stale startup snapshot is refused
// ---------------------------------------------------------------------------

/// Raw catalogue read of one subscription row via the PUBLIC system-store
/// path (mirrors `supervisor.rs::read_subscriptions`).
async fn subscription_row(follower: &ShamirDb, name: &str) -> Option<QueryValue> {
    let table = follower.system_store().subscriptions_table().await.ok()?;
    let refs = shamir_db::types::common::new_map();
    let ctx = table
        .info_store_read_view()
        .filter_context(&refs)
        .await
        .ok()?;
    let query = shamir_db::query::read::ReadQuery::new("subscriptions");
    let result = table.read(&query, &ctx).await.ok()?;
    result.records.iter().find_map(|r| {
        let value = r.as_value();
        if value.get("name").and_then(|v| v.as_str()) == Some(name) {
            Some(value.into_owned())
        } else {
            None
        }
    })
}

/// Create a Pull profile over `app/{repo}` plus an ACTIVE subscription
/// `sub_a` bound to it, on the follower catalogue.
async fn create_profile_and_subscription(follower: &ShamirDb, profile: &str, repo: &str) {
    let mut b = Batch::new();
    b.id(1);
    b.op(
        "profile",
        replication_profile(profile).stream(
            repl_scope("app").repo(repo).build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op(
        "sub",
        subscription("sub_a", "tcp://leader:9000", "pub_a", profile),
    );
    follower
        .execute("app", &b.try_build().expect("batch request encoding"))
        .await
        .expect("create profile+subscription");
}

/// Drop `sub_a` through the admin batch path.
async fn drop_sub_a(follower: &ShamirDb) {
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "drop",
        drop_subscription("sub_a")
            .hmac("direct-db-test")
            .build()
            .expect("build drop subscription"),
    );
    follower
        .execute("app", &b.try_build().expect("batch request encoding"))
        .await
        .expect("drop subscription");
}

/// S5c-X round 3 (P1-B): `start_subscription` re-validates its startup
/// snapshot against the CURRENT row under the control lock. A stale snapshot
/// (the row was dropped and re-created over a DIFFERENT profile/destination,
/// with a strictly bumped binding generation) is refused with `Ok(false)` —
/// nothing is marked, nothing is spawned — while the CURRENT snapshot starts
/// normally.
#[tokio::test]
async fn stale_startup_snapshot_is_refused_and_marks_nothing() {
    let leader = Arc::new(build_db(&["items"], false).await);
    leader
        .add_repo_as(
            "app",
            RepoConfig::new("other", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("items")),
            owner(),
        )
        .await
        .expect("leader second repo");
    let follower = Arc::new(build_db(&["items"], false).await);
    follower
        .add_repo_as(
            "app",
            RepoConfig::new("other", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("items")),
            owner(),
        )
        .await
        .expect("add second repo");
    let factory: ReplSourceFactory = {
        let leader = leader.clone();
        Arc::new(move |_sub: &Subscription| {
            Arc::new(InProcessReplSource::new((*leader).clone())) as Arc<dyn ReplSource>
        })
    };
    let sup =
        SubscriptionSupervisor::new(follower.clone(), factory, "follower-1").with_max_iterations(1);

    // G1: sub_a over prof_a / app/main.
    create_profile_and_subscription(&follower, "prof_a", "main").await;
    let g1_row = subscription_row(&follower, "sub_a").await.expect("row G1");
    let gen1 = g1_row
        .get("binding_generation")
        .and_then(|v| v.as_u64())
        .expect("binding_generation");
    let stale_sub = Subscription {
        name: "sub_a".into(),
        upstream: "tcp://leader:9000".into(),
        publication: "pub_a".into(),
        profile: "prof_a".into(),
        state: "active".into(),
        binding_generation: gen1,
        binding_destinations: vec![("app".into(), "main".into())],
    };

    // DROP + re-create sub_a over prof_b / app/other → generation G2.
    drop_sub_a(&follower).await;
    create_profile_and_subscription(&follower, "prof_b", "other").await;
    let g2_row = subscription_row(&follower, "sub_a").await.expect("row G2");
    let gen2 = g2_row
        .get("binding_generation")
        .and_then(|v| v.as_u64())
        .expect("binding_generation");
    assert!(gen2 > gen1, "re-creation must strictly bump the generation");

    // The STALE snapshot is refused: nothing started, nothing marked.
    assert!(
        matches!(sup.start_subscription(&stale_sub).await, Ok(false)),
        "a stale startup snapshot must be refused without starting anything"
    );
    assert!(!sup.is_running("sub_a"));
    assert_eq!(sup.active_count(), 0);
    let row = subscription_row(&follower, "sub_a").await.expect("row");
    assert_eq!(row.get("state").and_then(|v| v.as_str()), Some("active"));
    assert_eq!(
        row.get("binding_generation").and_then(|v| v.as_u64()),
        Some(gen2),
        "the refused start must not mark the replacement row"
    );
    for repo in ["main", "other"] {
        let destination = follower
            .get_db("app")
            .and_then(|d| d.get_repo(repo))
            .expect("follower repo");
        assert_eq!(
            destination.replication_bookmark().await.expect("bookmark"),
            0,
            "app/{repo} must be untouched by the refused start"
        );
    }

    // Seed 2 rows on the leader's G2 destination so the control leg can prove
    // genuine application. Determinism: the supervisor's long-poll budget
    // covers journal durability (same assumption as lease_gate_tests.rs's
    // write_rows fixture — no polling loops).
    let mut b = Batch::new();
    let (resolver, scope) = field_scope(&leader, "app", "other", &["id", "v"]).await;
    b.scopes([scope]);
    b.try_insert(
        "seed",
        shamir_query_builder::write::Insert::with_repo("other", "items").rows([
            shamir_query_builder::doc! { "id" => "k0", "v" => 0 },
            shamir_query_builder::doc! { "id" => "k1", "v" => 1 },
        ]),
        resolver.as_ref(),
    )
    .expect("seed insert lowers through the dictionary scope");
    leader
        .execute_as(
            owner(),
            "app",
            &b.try_build().expect("batch request encoding"),
        )
        .await
        .expect("leader seed");
    let v = leader
        .current_commit_version("app", "other")
        .await
        .expect("leader v");

    // Control leg: the CURRENT snapshot starts normally.
    let current_sub = Subscription {
        binding_generation: gen2,
        profile: "prof_b".into(),
        binding_destinations: vec![("app".into(), "other".into())],
        ..stale_sub
    };
    assert!(
        matches!(sup.start_subscription(&current_sub).await, Ok(true)),
        "the current snapshot must start"
    );
    assert!(sup.is_running("sub_a"));
    // T8: genuinely running AND applying — the loop is joined to completion
    // (max_iterations(1)); the follower bookmark must have reached the
    // leader's version on the G2 destination, not merely a registry entry.
    sup.wait_for_subscription("sub_a").await;
    let destination = follower
        .get_db("app")
        .and_then(|d| d.get_repo("other"))
        .expect("follower app/other");
    assert!(
        destination.replication_bookmark().await.expect("bookmark") >= v,
        "the control leg must actually apply on app/other"
    );
}

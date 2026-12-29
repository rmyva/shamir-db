//! Integration tests for T4-changes-since — one-shot "changes since version V"
//! journal read (the queryable foundation of #201).
//!
//! Verifies that:
//! - `ChangesSince { changes_since: 0 }` after a few commits returns the
//!   committed journal events (count ≥ the writes, `commit_version` ascends).
//! - A high cursor returns fewer / no events (resumable pull semantics).
//! - The result carries `gap_at` (null when no gap — the normal case).
//! - A principal without `Read` is denied.

use std::time::Duration;

use shamir_db::access::Actor;
use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::read::{OpSlot, QueryRecord, TypedReplyDto};
use shamir_types::types::value::QueryValue;

use crate::scope_util::{field_scope, RepoScope};

/// Standard in-memory test fixture: database `testdb`, repo `main`, table
/// `users`. Mirrors the `purge_history.rs` / `retention_ddl.rs` setup.
async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo(repo_config).await.unwrap();
    shamir
}

/// Insert a single named user inside its own transactional batch (each call
/// is its own commit → one changefeed event).
async fn insert_user(shamir: &ShamirDb, name: &str) {
    let scope = users_scope(shamir).await;
    let mut b = Batch::new();
    b.id(1);
    b.transactional();
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "i",
        insert("users").rows([doc! {
            "name" => name,
            "age"  => 30_i64,
        }]),
        scope.resolver.as_ref(),
    )
    .unwrap();
    shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
}

/// Resolver + wire scope for the `users` fields (FK1 numeric wire).
async fn users_scope(shamir: &ShamirDb) -> RepoScope {
    field_scope(shamir, "testdb", "main", &["name", "age"]).await
}

/// Run `ChangesSince { changes_since: cursor }` against `(testdb, main)` and
/// return the parsed result object `{ changes_since, events, gap_at }` as a `QueryValue`.
async fn run_changes_since(shamir: &ShamirDb, cursor: u64) -> QueryValue {
    let mut b = Batch::new();
    b.id(2);
    b.changes_since("cs", ddl::changes_since(cursor));
    let resp = shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("ChangesSince execute");
    let QueryRecord::TypedReply(dto) = &resp.results[&OpSlot(0)].records[0] else {
        panic!("ChangesSince result is a typed response record");
    };
    let TypedReplyDto::ChangesSinceResponse(response) = dto.as_ref() else {
        panic!("typed reply is a ChangesSinceResponse");
    };
    let bytes = rmp_serde::to_vec_named(response).expect("ChangesSince response encoding");
    rmp_serde::from_slice(&bytes).expect("ChangesSince named response value")
}

/// After three transactional inserts, `ChangesSince { changes_since: 0 }`
/// returns at least three events whose `commit_version`s strictly ascend.
///
/// The durable journal is flushed asynchronously by a background writer, so
/// the read is retried until the expected count is observed (mirrors the
/// polling pattern in `changefeed_e2e.rs`).
#[tokio::test]
async fn changes_since_zero_returns_committed_events_ascending() {
    let shamir = setup_shamir().await;

    insert_user(&shamir, "alice").await;
    insert_user(&shamir, "alice2").await;
    insert_user(&shamir, "alice3").await;

    // Poll until the journal has caught up.
    let mut result = QueryValue::Null;
    for _ in 0..3000 {
        result = run_changes_since(&shamir, 0).await;
        if result["events"].as_array().map(|a| a.len()).unwrap_or(0) >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let events = result["events"].as_array().expect("events is an array");
    assert!(
        events.len() >= 3,
        "expected at least 3 events, got {}; journal may have failed to flush",
        events.len()
    );

    // commit_version strictly ascends.
    let versions: Vec<u64> = events
        .iter()
        .map(|e| e["commit_version"].as_u64().expect("commit_version is u64"))
        .collect();
    for w in versions.windows(2) {
        assert!(
            w[0] < w[1],
            "commit_version must strictly ascend ({} < {})",
            w[0],
            w[1]
        );
    }

    // The echoed cursor matches the request.
    assert_eq!(result["changes_since"].as_u64(), Some(0u64));
    // gap_at is present in the result shape (null when no gap — the normal
    // case for these low-volume writes).
    assert!(
        result.get("gap_at").is_some(),
        "gap_at must be surfaced to the client (null or a version)"
    );
    assert!(result["gap_at"].is_null(), "no gap expected here");

    // Sanity: each event names the repo and the users table.
    for ev in events {
        assert_eq!(ev["repo"].as_str(), Some("main"));
        let changes = ev["changes"].as_array().expect("changes is an array");
        assert!(!changes.is_empty(), "each event carries >= 1 record change");
        assert_eq!(changes[0]["table"].as_str(), Some("users"));
    }
}

// ---------------------------------------------------------------------------
// Test 2: a high cursor returns fewer / no events
// ---------------------------------------------------------------------------

/// `ChangesSince` at a cursor at/above the highest committed version returns
/// an empty events list (resumable pull past the tail).
#[tokio::test]
async fn changes_since_high_cursor_returns_fewer_events() {
    let shamir = setup_shamir().await;

    insert_user(&shamir, "bob").await;

    // First find the highest committed version via a changes_since: 0 read.
    let mut highest: u64 = 0;
    for _ in 0..3000 {
        let result = run_changes_since(&shamir, 0).await;
        if let Some(arr) = result["events"].as_array() {
            if !arr.is_empty() {
                if let Some(v) = arr
                    .iter()
                    .filter_map(|e| e["commit_version"].as_u64())
                    .max()
                {
                    highest = v;
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(highest > 0, "expected at least one committed event");

    // Cursor AT the highest version → strict-after semantics → empty.
    let result = run_changes_since(&shamir, highest).await;
    let events = result["events"].as_array().expect("events is an array");
    assert!(
        events.is_empty(),
        "cursor at the highest version must return no events, got {}",
        events.len()
    );
    assert_eq!(result["changes_since"].as_u64(), Some(highest));
    assert!(result["gap_at"].is_null());
}

// ---------------------------------------------------------------------------
// Test 3: gap_at is surfaced (null in the no-gap case)
// ---------------------------------------------------------------------------

/// Confirms the result always carries a `gap_at` field. In the normal
/// low-volume case it is `null`; the CF-1 re-sync signal is never swallowed
/// by the wire shape. (A non-null gap requires engineering a journal-channel
/// overflow, which is exercised at the changefeed unit-test layer.)
#[tokio::test]
async fn result_always_carries_gap_at_field() {
    let shamir = setup_shamir().await;
    insert_user(&shamir, "carol").await;

    let result = run_changes_since(&shamir, 0).await;
    assert!(
        result.get("gap_at").is_some(),
        "gap_at MUST be present in the ChangesSince result (CF-1 re-sync signal)"
    );
}

// ---------------------------------------------------------------------------
// Test 4: access denied without Read permission
// ---------------------------------------------------------------------------

/// A principal without `Read` permission is denied `ChangesSince`.
/// Mirrors `purge_denied_without_permission` in `purge_history.rs`.
#[tokio::test]
async fn changes_since_denied_without_read() {
    let shamir = setup_shamir().await;
    insert_user(&shamir, "dave").await;

    // Lock the database to owner-only (mode 0o700); chown to uid=1.
    // User(999) falls into "other" → no access bits → Read denied.
    let mut b = Batch::new();
    b.id(1);
    let chown_h = b.chown(
        "chown",
        ddl::chown(ddl::res::database("testdb"), 1)
            .hmac("dummy")
            .build()
            .expect("build Chown"),
    );
    let chmod_h = b.chmod(
        "chmod",
        ddl::chmod(ddl::res::database("testdb"), 0o700)
            .hmac("dummy")
            .build()
            .expect("build Chmod"),
    );
    b.after(&chmod_h, &chown_h);
    shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    // Non-owner tries ChangesSince → access_denied.
    let mut b = Batch::new();
    b.id(2);
    b.changes_since("cs", ddl::changes_since(0));
    let err = shamir
        .execute_as(
            Actor::User(999),
            "testdb",
            &b.try_build().expect("batch request encoding"),
        )
        .await
        .expect_err("User(999) must be denied ChangesSince");
    assert_eq!(
        err.code(),
        Some("access_denied"),
        "expected code 'access_denied', got: {:?} ({})",
        err.code(),
        err
    );
}

/// The incarnations of the `users` changes since 0, one per change.
async fn users_incarnations(shamir: &ShamirDb, ask: bool) -> Vec<Option<[u8; 16]>> {
    let mut b = Batch::new();
    b.id(3);
    let op = ddl::changes_since(0);
    b.changes_since("cs", if ask { op.incarnations() } else { op });
    let resp = shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("ChangesSince execute");
    let QueryRecord::TypedReply(dto) = &resp.results[&OpSlot(0)].records[0] else {
        panic!("ChangesSince result is a typed response record");
    };
    let TypedReplyDto::ChangesSinceResponse(response) = dto.as_ref() else {
        panic!("typed reply is a ChangesSinceResponse");
    };
    response
        .events
        .iter()
        .flat_map(|event| &event.changes)
        .filter(|change| change.table == "users")
        .map(|change| change.incarnation)
        .collect()
}

/// A table dropped and created again under its name is another incarnation,
/// named only to a caller that asks.
#[tokio::test]
async fn a_recreated_table_shows_as_another_incarnation_when_asked() {
    // Through `ShamirDb`, which gives the table its incarnation.
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    shamir.add_repo("testdb", repo_config).await.unwrap();
    insert_user(&shamir, "alice").await;
    assert!(shamir.drop_table("testdb", "main", "users").await.unwrap());
    shamir
        .add_table("testdb", "main", "users", false)
        .await
        .unwrap();
    insert_user(&shamir, "bob").await;

    let mut named = Vec::new();
    for _ in 0..3000 {
        named = users_incarnations(&shamir, true).await;
        if named.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(named.len(), 2, "{named:?}");
    assert!(named.iter().all(Option::is_some), "{named:?}");
    assert_ne!(named[0], named[1]);
    assert_eq!(users_incarnations(&shamir, false).await, vec![None, None]);
}

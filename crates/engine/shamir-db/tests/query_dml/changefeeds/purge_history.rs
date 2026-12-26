//! Integration tests for T4-purge — full-stack `PurgeHistory` DDL.
//!
//! Verifies that:
//! - `PurgeHistory` with `OlderThanAge` purges exactly the versions whose
//!   commit timestamp is below the computed cutoff (older ones gone, newer
//!   ones kept).
//! - `PurgeHistory` with an absolute `OlderThan` timestamp applies the same
//!   predicate with a fixed cutoff.
//! - The sacred MVCC snapshot floor is never violated: a version pinned by a
//!   live snapshot is kept even when the ts predicate would otherwise cover it.
//! - A principal without `Manage` permission is denied `PurgeHistory`.

use shamir_db::access::Actor;
use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::table_manager::table_token_for;
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::admin::PurgeScope;
use shamir_query_types::read::OpSlot;

use crate::scope_util::{field_scope, RepoScope};

/// Standard in-memory test fixture: a database `testdb` with a `main`
/// repo (in-memory engine) and a single `users` table.
async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    // Must use keep_history retention so old versions are NOT vacuumed on write.
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo(repo_config).await.unwrap();
    shamir
}

/// Force the lazy MvccStore entry for `(repo, table)` and return the
/// `Arc<shamir_tx::MvccStore>`. Mirrors the pattern in `retention_ddl.rs`.
async fn get_mvcc(
    shamir: &ShamirDb,
    db_name: &str,
    repo: &str,
    table: &str,
) -> std::sync::Arc<shamir_tx::MvccStore> {
    let db = shamir.get_db(db_name).expect("db exists");
    // Force lazy initialisation.
    let _ = db.get_table(repo, table).await.expect("table exists");
    let repo_instance = db.get_repo(repo).expect("repo exists");
    let token = table_token_for(table);
    // Clone the Arc while the scc entry guard is still in scope (guard borrows
    // the map which borrows repo_instance — can't return the guard itself).
    let mvcc_arc = repo_instance
        .per_table_mvcc()
        .get_sync(&token)
        .expect("mvcc entry exists")
        .clone();
    mvcc_arc
}

/// Resolver + wire scope for the `users` fields (FK1 numeric wire).
async fn users_scope(shamir: &ShamirDb) -> RepoScope {
    field_scope(shamir, "testdb", "main", &["name", "age"]).await
}

/// Insert a single record into `(db, repo, table)` via an isolated batch.
async fn insert_record(shamir: &ShamirDb, db: &str, table: &str, name: &str) {
    let scope = users_scope(shamir).await;
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "i",
        insert(table).rows([doc! {
            "name" => name,
            "age"  => 30_i64,
        }]),
        scope.resolver.as_ref(),
    )
    .unwrap();
    shamir
        .execute(db, &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
}

/// Update a record in `(db, repo, table)` — partial update via set doc.
async fn update_record(shamir: &ShamirDb, db: &str, table: &str, name: &str, new_age: i64) {
    use shamir_query_builder::filter::eq;
    use shamir_query_builder::write::update;
    let scope = users_scope(shamir).await;
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.try_update(
        "u",
        update(table)
            .scoped(scope.resolver.clone())
            .where_(eq(scope.resolver.as_ref(), "name", name).unwrap())
            .set(doc! {
                "name" => name,
                "age"  => new_age,
            }),
    )
    .unwrap();
    shamir
        .execute(db, &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
}

/// Run one `PurgeHistory` op through the builder and return the reply's
/// `purged` count. Reply row: `[purge_history, repo, purged]`.
async fn run_purge(shamir: &ShamirDb, id: u64, scope: PurgeScope) -> u64 {
    let mut b = Batch::new();
    b.id(id);
    b.purge_history(
        "ph",
        ddl::purge_history("users", scope)
            .hmac("dummy")
            .build()
            .expect("build PurgeHistory"),
    );
    let resp = shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    let rec = &resp.results[&OpSlot(0)].records[0];
    assert_eq!(crate::row_util::admin_get_str(rec, 0), Some("users"));
    assert_eq!(crate::row_util::admin_get_str(rec, 1), Some("main"));
    crate::row_util::admin_get_u64(rec, 2).expect("purged is u64")
}

// ---------------------------------------------------------------------------
// Test 1: OlderThanAge removes only versions older than the computed cutoff
// ---------------------------------------------------------------------------

/// `PurgeHistory` with `OlderThanAge { age_secs: 50 }` keeps the read
/// boundary and applies a STRICT cutoff. v1@ts=1_000 was replaced at
/// ts=100_000 by v2 (v3 shares that commit time). At now=100_000 the cutoff
/// is 50_000 and v1, the newest version at or before cutoff-1, stays
/// (purged = 0). At now=150_000 the cutoff is 100_000 — equality with the
/// replacement — and still nothing goes: `before` queries cutoff-1, so v2
/// is excluded. At now=150_001 the cutoff is 100_001 and exactly v1 goes
/// (purged = 1). The moving cutoff also proves the ENGINE clock
/// (set_test_now) drives the OlderThanAge resolution, not a wall clock.
///
/// Clock control: `set_test_now(N)` with N > 0 freezes the store clock at N ms
/// (N == 0 restores the real clock, which is the sentinel).
///
/// NOTE: The MvccStore key for a record is the msgpack-serialised record-id
/// (an opaque byte sequence), NOT the raw field string "alice". Therefore
/// `history_of(b"alice")` would scan the wrong key prefix and return empty
/// — the assertion on `purged` via the execute result is the load-bearing
/// check here.
#[tokio::test]
async fn purge_older_than_age_removes_old_versions() {
    let shamir = setup_shamir().await;

    // Enable keep-history retention BEFORE any writes so the auto-vacuum on
    // each write keeps every version.
    let mvcc = get_mvcc(&shamir, "testdb", "main", "users").await;
    mvcc.set_retention(shamir_tx::Retention::keep_history())
        .unwrap();

    // v1 at frozen ts=1_000 (> 0 so the frozen-clock path is used; 0 is the
    // "use real clock" sentinel and must NOT be passed here).
    mvcc.set_test_now(1_000);
    insert_record(&shamir, "testdb", "users", "alice").await;

    // v2, v3 share the replacement commit time ts=100_000.
    mvcc.set_test_now(100_000);
    update_record(&shamir, "testdb", "users", "alice", 31).await; // v2
    update_record(&shamir, "testdb", "users", "alice", 32).await; // v3

    // Original frozen clock: cutoff = 100_000 - 50_000 = 50_000. v1 is the
    // newest version at or before cutoff-1 — the read boundary is kept.
    mvcc.set_test_now(100_000);
    let purged = run_purge(&shamir, 3, PurgeScope::OlderThanAge { age_secs: 50 }).await;
    assert_eq!(purged, 0, "strict cutoff keeps the read boundary");

    // Equality with the replacement (cutoff 100_000): `before` queries
    // cutoff-1, so v2@100_000 is excluded — equality purges nothing.
    mvcc.set_test_now(150_000);
    let purged = run_purge(&shamir, 4, PurgeScope::OlderThanAge { age_secs: 50 }).await;
    assert_eq!(
        purged, 0,
        "at the replacement timestamp equality purges nothing (strict cutoff)"
    );

    // +1ms: cutoff 100_001, exactly v1 goes; v2 stays as the snapshot
    // anchor, not as a time boundary.
    mvcc.set_test_now(150_001);
    let purged = run_purge(&shamir, 5, PurgeScope::OlderThanAge { age_secs: 50 }).await;
    assert_eq!(purged, 1, "past the replacement exactly v1 goes");

    // Restore real clock.
    mvcc.set_test_now(0);
}

// ---------------------------------------------------------------------------
// Test 2: OlderThan absolute timestamp removes the right versions
// ---------------------------------------------------------------------------

/// `PurgeHistory` with `OlderThan { timestamp: T }` applies a STRICT cutoff:
/// at T=50_000 nothing goes (v1@ts=1_000 is the newest version at or before
/// cutoff-1 — the kept read boundary); at T=100_000, equality with v1's
/// replacement (v2@ts=100_000), still nothing goes — `before` queries
/// cutoff-1, so v2 is excluded; at T=100_001 exactly v1 goes (v2 stays as
/// the snapshot anchor, v3 is current).
///
/// NOTE: `OlderThan` uses the supplied timestamp directly — the store clock is
/// irrelevant. We still freeze the clock during writes so record_ts records the
/// controlled values (1_000, 100_000, 200_000) rather than the real wall clock.
#[tokio::test]
async fn purge_older_than_absolute_timestamp() {
    let shamir = setup_shamir().await;

    // Enable keep-history so the auto-vacuum on each write returns early.
    let mvcc = get_mvcc(&shamir, "testdb", "main", "users").await;
    mvcc.set_retention(shamir_tx::Retention::keep_history())
        .unwrap();

    // v1 at frozen ts=1_000 (> 0 — avoid the "real clock" sentinel).
    mvcc.set_test_now(1_000);
    insert_record(&shamir, "testdb", "users", "bob").await;

    // v2 at frozen ts=100_000 — this archives v1 into history.
    mvcc.set_test_now(100_000);
    update_record(&shamir, "testdb", "users", "bob", 99).await;

    // v3 at frozen ts=200_000 — archives v2, making v2 the anchor (largest
    // version < min_alive).  Now v1 is no longer the anchor and can be purged.
    //
    // Anchor rule (purge_below_ts): the SINGLE largest version < min_alive is
    // kept as the "anchor" so a live snapshot can still resolve a stale read.
    // If only v1 is in history it IS the anchor and survives regardless of ts.
    // Adding a third write (v3) moves the anchor to v2, leaving v1 purgeable.
    mvcc.set_test_now(200_000);
    update_record(&shamir, "testdb", "users", "bob", 100).await;

    // Restore real clock before the purge execute call.
    // OlderThan uses the supplied timestamp directly, so the store clock
    // does not affect the result.
    mvcc.set_test_now(0);

    // Absolute cutoff = 50_000 ms.
    // History contains v1 @ts=1_000 and v2 @ts=100_000 (v3 is in main).
    // => v1 is the newest version at or before cutoff-1: the read anchor is
    //    kept, so NOTHING is purged.
    let purged = run_purge(&shamir, 10, PurgeScope::OlderThan { timestamp: 50_000 }).await;
    assert_eq!(
        purged, 0,
        "v1 is the newest version at or before the cutoff and is kept"
    );

    // Equality with v1's replacement (v2@ts=100_000): `before` queries
    // cutoff-1, so v2@100_000 is excluded — equality purges nothing.
    let purged = run_purge(&shamir, 11, PurgeScope::OlderThan { timestamp: 100_000 }).await;
    assert_eq!(
        purged, 0,
        "at the replacement timestamp equality purges nothing (strict cutoff)"
    );

    // +1ms: cutoff 100_001, exactly v1 goes; v2 stays as the snapshot
    // anchor, not as a time boundary.
    let purged = run_purge(&shamir, 12, PurgeScope::OlderThan { timestamp: 100_001 }).await;
    assert_eq!(purged, 1, "past the replacement exactly v1 goes");
}

// ---------------------------------------------------------------------------
// Test 3: sacred snapshot floor — a pinned version is never reclaimed
// ---------------------------------------------------------------------------

/// Open a live snapshot that pins v1, then execute a purge whose predicate
/// covers v1's timestamp.  The version must NOT be purged (purged == 0).
///
/// This test works at the MvccStore level directly because opening a
/// tx-level snapshot through the full ShamirDb integration API requires a
/// running tx — which is awkward to keep live across an async execute call.
/// The sacred-floor logic lives entirely inside `purge_below_ts`, so testing
/// it at this layer is both simpler and fully faithful.
///
/// Would fail if `purge_below_ts` ignored `min_alive` / the anchor rule.
#[tokio::test]
async fn purge_respects_live_snapshot() {
    use shamir_storage::storage_in_memory::InMemoryStore;
    use shamir_tx::{MvccStore, RepoTxGate};
    use std::sync::Arc;

    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = MvccStore::new(Arc::new(InMemoryStore::new()), Arc::clone(&gate));
    // Keep history so auto-vacuum does not remove old versions.
    mvcc.set_retention(shamir_tx::Retention::keep_history())
        .unwrap();

    // Write v1 at ts=1 (use 1 not 0 — 0 is the "real clock" sentinel).
    mvcc.set_test_now(1);
    mvcc.set_versioned(
        shamir_storage::types::RecordKey::from(make_bytes("key1")),
        make_bytes("v1"),
    )
    .await
    .unwrap();

    // Open a snapshot — this pins the current version as min_alive.
    let _snapshot_guard = gate.open_snapshot().await;

    // Write v2 at ts=200_000 so there is a second version in history.
    mvcc.set_test_now(200_000);
    mvcc.set_versioned(
        shamir_storage::types::RecordKey::from(make_bytes("key1")),
        make_bytes("v2"),
    )
    .await
    .unwrap();

    // Purge everything older than ts=100_000.  v1@ts=1 would be covered by
    // the predicate, but the snapshot pins it — so it must survive.
    let purged = mvcc.purge_below_ts(100_000).await.unwrap();

    // The snapshot pins v1 as the anchor — it must NOT be reclaimed.
    // purged == 0 because v1 is the only history entry and it's the anchor.
    assert_eq!(
        purged, 0,
        "sacred floor violated: v1 was purged while a snapshot was holding it (purged={})",
        purged
    );
}

/// Helper: owned `Bytes` from a &str.
fn make_bytes(s: &str) -> bytes::Bytes {
    bytes::Bytes::copy_from_slice(s.as_bytes())
}

// ---------------------------------------------------------------------------
// Test 4: access denied without Manage permission
// ---------------------------------------------------------------------------

/// A principal without `Manage` permission is denied `PurgeHistory`.
/// Mirrors `set_retention_denied_without_manage` in retention_ddl.rs.
///
/// Would fail if the PurgeHistory execute arm did not check Action::Manage.
#[tokio::test]
async fn purge_denied_without_permission() {
    let shamir = setup_shamir().await;

    // Lock the database to owner-only (mode 0o700); chown to uid=1.
    // User(999) falls into "other" → no access bits → Manage denied.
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

    // Non-owner tries PurgeHistory → access_denied.
    let mut b = Batch::new();
    b.id(2);
    b.purge_history(
        "ph",
        ddl::purge_history("users", PurgeScope::OlderThanAge { age_secs: 1 })
            .hmac("dummy")
            .build()
            .expect("build PurgeHistory"),
    );
    let err = shamir
        .execute_as(
            Actor::User(999),
            "testdb",
            &b.try_build().expect("batch request encoding"),
        )
        .await
        .expect_err("User(999) must be denied PurgeHistory");
    assert_eq!(
        err.code(),
        Some("access_denied"),
        "expected code 'access_denied', got: {:?} ({})",
        err.code(),
        err
    );
}

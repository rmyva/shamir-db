//! S5c-X round 5 — B1 (DROP DATABASE CASCADE table bug) and B4 (typed,
//! coded guard errors), through the ADMIN DISPATCH surface
//! (`shamir.execute(...)` + `err.code()`).

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    drop_db, drop_repo, drop_subscription, rename_repo, repl_scope, replication_profile,
    subscription,
};
use shamir_query_builder::doc;
use shamir_query_builder::Query;
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_query_types::batch::BatchError;
use shamir_query_types::read::OpSlot;

use crate::shamir_db::dict_scope::field_scope;
use crate::types::value::QueryValue;

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::ShamirDb;

/// In-memory ShamirDb with `testdb/main` (users table) and `otherdb/main`
/// (users table) — `otherdb` is the populated-unrelated control.
async fn setup() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let testdb = shamir.create_db("testdb").await.expect("create_db");
    testdb
        .add_repo(
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(crate::engine::table::TableConfig::new("users")),
        )
        .await
        .unwrap();
    let otherdb = shamir.create_db("otherdb").await.expect("create_db");
    otherdb
        .add_repo(
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(crate::engine::table::TableConfig::new("users")),
        )
        .await
        .unwrap();
    shamir
}

/// Insert one row `(name, age)` into `{db}/{repo}.users`.
async fn insert_row(shamir: &ShamirDb, db: &str, repo: &str, name: &str, age: i64) {
    let mut b = Batch::new();
    b.id(1);
    let rs = field_scope(shamir, db, repo, &["name", "age"]).await;
    b.scopes([rs.scope]);
    b.try_insert(
        "ins",
        shamir_query_builder::write::Insert::with_repo(repo, "users")
            .row(doc! { "name" => name, "age" => age }),
        &*rs.resolver,
    )
    .expect("fixture insert build");
    shamir
        .execute(
            db,
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
}

/// Plain SELECT against `{db}/{repo}.users`, returning the served row as a
/// named `QueryValue` map: numeric wire rows are ID-keyed `Full` DVal maps,
/// lowered through the fixture dictionary.
async fn read_users(shamir: &ShamirDb, db: &str, repo: &str) -> Result<QueryValue, BatchError> {
    let mut b = Batch::new();
    b.id(9);
    let rs = field_scope(shamir, db, repo, &["name", "age"]).await;
    b.scopes([rs.scope]);
    b.try_query(
        "r",
        Query::with_repo(repo, "users").with_scope(std::rc::Rc::clone(&rs.resolver)),
    )
    .expect("fixture query build");
    let resp = shamir
        .execute(
            db,
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await?;
    let rec = &resp.results[&OpSlot(0)].records[0];
    Ok(crate::shamir_db::dict_scope::served_row(
        rec,
        &*rs.resolver,
        &["name", "age"],
    ))
}

/// Create ONE Pull profile over `testdb/main` plus an ACTIVE subscription
/// bound to it (builder-only batches).
async fn create_profile_and_subscription(shamir: &ShamirDb, sub: &str, profile: &str) {
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "profile",
        replication_profile(profile).stream(
            repl_scope("testdb").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op("sub", subscription(sub, "tcp://peer:9000", "pub", profile));
    shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
}

/// B1 (round 5): `DROP DATABASE destdb CASCADE` executed FROM the `sessdb`
/// session must drop DESTDB's tables — never the session database's
/// same-named tables (master bug: the cascade loop passed `self.db_name`).
/// Red on master's bug: the session db's `users` table would be dropped and
/// stop serving Alice while `destdb` survives.
#[tokio::test]
async fn drop_db_cascade_from_session_db_spares_session_db() {
    let shamir = setup().await;
    let sessdb = shamir.create_db("sessdb").await.expect("create_db");
    sessdb
        .add_repo(
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(crate::engine::table::TableConfig::new("users")),
        )
        .await
        .unwrap();
    let destdb = shamir.create_db("destdb").await.expect("create_db");
    destdb
        .add_repo(
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(crate::engine::table::TableConfig::new("users")),
        )
        .await
        .unwrap();
    insert_row(&shamir, "sessdb", "main", "Alice", 30).await;
    insert_row(&shamir, "destdb", "main", "Bob", 40).await;

    // No subscription bindings: the cascade must run — against DESTDB.
    let mut b = Batch::new();
    b.id(3);
    b.op(
        "drop",
        drop_db("destdb")
            .cascade()
            .hmac("test")
            .build()
            .expect("build op"),
    );
    shamir
        .execute(
            "sessdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    assert!(shamir.get_db("destdb").is_none(), "destdb must be dropped");
    assert!(
        shamir.get_db("sessdb").is_some(),
        "the session database must survive"
    );
    let served = read_users(&shamir, "sessdb", "main").await.unwrap();
    assert_eq!(
        served.get("name").and_then(|v| v.as_str()),
        Some("Alice"),
        "the session db's same-named table must keep its row"
    );
}

/// B4 (round 5): DROP REPO over a bound destination is refused with the
/// typed `replication_destination_bound` code; the message names the
/// subscription AND its binding generation.
#[tokio::test]
async fn drop_repo_over_bound_destination_refused_with_typed_code() {
    let shamir = setup().await;
    insert_row(&shamir, "testdb", "main", "Alice", 30).await;
    create_profile_and_subscription(&shamir, "sub", "prof").await;

    let mut b = Batch::new();
    b.id(3);
    b.op(
        "drop",
        drop_repo("main").hmac("test").build().expect("build op"),
    );
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.code(),
        Some("replication_destination_bound"),
        "the bound refusal must carry the dedicated code: {err}"
    );
    assert!(
        err.to_string().contains("sub") && err.to_string().contains("binding generation"),
        "the refusal must name the subscription and its binding generation: {err}"
    );
    assert!(
        shamir.get_db("testdb").unwrap().get_repo("main").is_some(),
        "the refused drop must not remove the repo"
    );
}

/// B4 (round 5): RENAME REPO over a bound destination keeps the typed code
/// through the admin dispatch (no flattening to uncoded text).
#[tokio::test]
async fn rename_repo_over_bound_destination_preserves_typed_code() {
    let shamir = setup().await;
    insert_row(&shamir, "testdb", "main", "Alice", 30).await;
    create_profile_and_subscription(&shamir, "sub", "prof").await;

    let mut b = Batch::new();
    b.id(3);
    b.op("rename", rename_repo("main", "main2"));
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.code(),
        Some("replication_destination_bound"),
        "the rename refusal must preserve the dedicated code: {err}"
    );
    assert!(
        shamir.get_db("testdb").unwrap().get_repo("main").is_some(),
        "the refused rename must not move the repo"
    );
    assert!(read_users(&shamir, "testdb", "main").await.is_ok());
}

/// B4 (round 5): DROP SUBSCRIPTION of a quarantined subscription is refused
/// with `replication_destination_quarantined` and the truthful remedy text.
#[tokio::test]
async fn drop_quarantined_subscription_refused_with_typed_code() {
    let shamir = setup().await;
    insert_row(&shamir, "testdb", "main", "Alice", 30).await;
    create_profile_and_subscription(&shamir, "sub", "prof").await;
    shamir
        .mark_subscription_resync_required("sub", 7, 3)
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(3);
    b.op(
        "drop",
        drop_subscription("sub")
            .hmac("test")
            .build()
            .expect("build op"),
    );
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.code(),
        Some("replication_destination_quarantined"),
        "the quarantine refusal must carry the dedicated code: {err}"
    );
    assert!(
        err.to_string().contains("in-place abandonment"),
        "the refusal must state in-place abandonment is not supported: {err}"
    );
}

/// B2 (round 5): with the terminal flush fault armed, the quarantine keys
/// are PREPUBLISHED while the row persist/flush fails — every lifecycle op
/// over the covered destination is refused with the typed codes, and a
/// populated unrelated repo stays readable.
#[tokio::test]
async fn prepublished_quarantine_cache_blocks_destination_lifecycle() {
    let shamir = setup().await;
    insert_row(&shamir, "testdb", "main", "Alice", 30).await;
    insert_row(&shamir, "otherdb", "main", "Carol", 50).await;
    create_profile_and_subscription(&shamir, "sub", "prof").await;

    // Arm the flush fault: the terminal marking prepublishes its cache keys
    // and then FAILS before durability — the keys stay until restart/refresh.
    let fault = crate::shamir_db::shamir_db::SeedCatalogueFlushFaultForTest::arm(&shamir);
    assert!(
        shamir
            .mark_subscription_resync_required("sub", 7, 3)
            .await
            .is_err(),
        "the injected flush fault must fail the terminal marking"
    );

    // DROP SUBSCRIPTION → quarantined.
    let mut b = Batch::new();
    b.id(3);
    b.op(
        "dropsub",
        drop_subscription("sub")
            .hmac("test")
            .build()
            .expect("build op"),
    );
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.code(),
        Some("replication_destination_quarantined"),
        "{err}"
    );

    // DROP REPO → bound.
    let mut b = Batch::new();
    b.id(4);
    b.op(
        "droprepo",
        drop_repo("main").hmac("test").build().expect("build op"),
    );
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("replication_destination_bound"), "{err}");

    // DROP REPO CASCADE → bound.
    let mut b = Batch::new();
    b.id(5);
    b.op(
        "dropcasc",
        drop_repo("main")
            .cascade()
            .hmac("test")
            .build()
            .expect("build op"),
    );
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("replication_destination_bound"), "{err}");

    // RENAME REPO → bound.
    let mut b = Batch::new();
    b.id(6);
    b.op("rename", rename_repo("main", "main2"));
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("replication_destination_bound"), "{err}");

    // The populated unrelated repo is untouched and readable.
    let served = read_users(&shamir, "otherdb", "main").await.unwrap();
    assert_eq!(served.get("name").and_then(|v| v.as_str()), Some("Carol"));

    drop(fault);
}

/// Round 6 item 8: `ensure_drop_allowed` consults EVERY bound destination,
/// not only the first. `sub` binds [main, side]; ONLY `side` is
/// pending-quarantined (its cache key is prepublished directly, the durable
/// row stays healthy). The DROP must be refused with the typed quarantine
/// code and the row must survive.
/// COUNTERFACTUAL: reverting to the pre-round-6 FIRST-destination-only
/// check turns this red — the first-only check examined `main` (healthy)
/// and let the DROP of a subscription whose SECOND destination is
/// quarantined through, detaching quarantine coverage from `side`.
#[tokio::test]
async fn drop_subscription_refused_when_any_bound_destination_is_quarantined() {
    let shamir = setup().await;
    // ONE profile bound to TWO destinations: [main (healthy), side (pending)].
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "profile",
        replication_profile("prof")
            .stream(
                repl_scope("testdb").repo("main").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            )
            .stream(
                repl_scope("testdb").repo("side").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            ),
    );
    b.op("sub", subscription("sub", "tcp://peer:9000", "pub", "prof"));
    // `side` (the second destination) must exist for the scope resolution.
    shamir
        .get_db("testdb")
        .unwrap()
        .add_repo(
            RepoConfig::new("side", BoxRepoFactory::in_memory())
                .add_table(crate::engine::table::TableConfig::new("users")),
        )
        .await
        .unwrap();
    shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    // Prepublish the pending quarantine key for the SECOND destination only
    // (pub(crate) cache seam — no durable row change). Round 7 item 5:
    // pending claims carry an owner.
    shamir.resync_quarantine.publish(
        [(
            ("testdb".to_string(), "side".to_string()),
            "pending (test seam)".to_string(),
        )],
        "sub:1",
    );

    let mut b = Batch::new();
    b.id(3);
    b.op(
        "drop",
        drop_subscription("sub")
            .hmac("test")
            .build()
            .expect("build op"),
    );
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.code(),
        Some("replication_destination_quarantined"),
        "the pending SECOND destination must refuse the drop: {err}"
    );
}

/// Round 7 item 8: the blocker's `quarantined` flag is evaluated over EVERY
/// matching destination of the row, not only the FIRST. `sub` binds
/// [main (healthy), side (pending via a direct cache prepublish)]; a
/// database-wide guard call must report the row with `quarantined: true`
/// because its SECOND matching destination is pending.
/// COUNTERFACTUAL: reverting to the pre-round-7 FIRST-match classification
/// turns this red — the first matching destination (`main`) is healthy, so
/// the blocker was reported `quarantined: false` even though a bound
/// destination of the same row is pending-quarantined.
#[tokio::test]
async fn blocker_quarantined_flag_covers_any_matching_pending_destination() {
    let shamir = setup().await;
    shamir
        .get_db("testdb")
        .unwrap()
        .add_repo(
            RepoConfig::new("side", BoxRepoFactory::in_memory())
                .add_table(crate::engine::table::TableConfig::new("users")),
        )
        .await
        .unwrap();
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "profile",
        replication_profile("prof")
            .stream(
                repl_scope("testdb").repo("main").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            )
            .stream(
                repl_scope("testdb").repo("side").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            ),
    );
    b.op("sub", subscription("sub", "tcp://peer:9000", "pub", "prof"));
    shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    // Prepublish the pending key for the SECOND destination only (the
    // durable row stays healthy).
    shamir.resync_quarantine.publish(
        [(
            ("testdb".to_string(), "side".to_string()),
            "pending (test seam)".to_string(),
        )],
        "sub:1",
    );

    // Database-wide guard: BOTH destinations of `sub` match. Direct
    // unit-style call — the typed error text must name the blocker with
    // `quarantined: true`.
    let err = shamir
        .ensure_destinations_unbound("testdb", None, "DROP DATABASE")
        .await
        .expect_err("a pending bound destination must block the database drop");
    let detail = match &err {
        crate::DbError::ReplicationDestinationBound { detail } => detail.clone(),
        other => panic!("typed bound error expected, got {other}"),
    };
    assert!(
        detail.contains("sub (binding generation"),
        "the blocking row must be named: {detail}"
    );
    assert!(
        detail.contains("quarantined: true"),
        "the SECOND destination being pending must classify the blocker as \
         quarantined: {detail}"
    );
}

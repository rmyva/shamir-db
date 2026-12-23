//! Integration tests for T3 — DDL retention wiring.
//!
//! Verifies that:
//! - `CreateTable` with `retention` applies the policy to the table's
//!   `MvccStore` at creation time.
//! - `SetRetention` changes a live table's policy on the fly (no
//!   migration) and the new policy governs subsequent writes.
//! - A principal without `Manage` permission is denied `SetRetention`.
//! - The policy survives a restart and a table rename.

use std::future::Future;
use std::task::Poll;

use shamir_db::access::Actor;
use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::{MvccRetention, RepoConfig};
use shamir_db::engine::table::table_manager::table_token_for;
use shamir_db::engine::table::TableConfig;
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;

use shamir_query_builder::ddl;
use shamir_query_types::admin::Retention;
use shamir_query_types::read::OpSlot;

/// Standard in-memory test fixture: a database `testdb` with a `main`
/// repo (in-memory engine) and a single `users` table.
async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo(repo_config).await.unwrap();
    shamir
}

/// Look up the live `MvccStore` for `(db, repo, table)` and return a
/// snapshot of its current retention policy. Forces table instantiation
/// via `get_table` first (per_table_mvcc is lazily populated).
async fn table_retention(
    shamir: &ShamirDb,
    db_name: &str,
    repo: &str,
    table: &str,
) -> MvccRetention {
    let db = shamir.get_db(db_name).expect("db exists");
    // Force the lazy MvccStore entry.
    let _ = db.get_table(repo, table).await.expect("table exists");
    let repo_instance = db.get_repo(repo).expect("repo exists");
    let token = table_token_for(table);
    let entry = repo_instance
        .per_table_mvcc()
        .get_sync(&token)
        .expect("mvcc entry exists");
    **entry.retention()
}

// ---------------------------------------------------------------------------
// CreateTable with retention
// ---------------------------------------------------------------------------

/// Creating a table with `retention: { max_count: 5 }` applies that
/// policy to the table's `MvccStore`.
#[tokio::test]
async fn create_table_with_retention_applies_policy() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.create_table(
        "ct",
        ddl::create_table("events").retention(Retention {
            max_count: Some(5),
            ..Default::default()
        }),
    );
    let resp = shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(
        crate::admin_str::admin_get_str(&resp.results[&OpSlot(0)].records[0], 0),
        Some("events")
    );
    assert_eq!(
        crate::admin_bool::admin_get_bool(&resp.results[&OpSlot(0)].records[0], 2),
        Some(true)
    );

    // The table's MvccStore must report the retention we set.
    let policy = table_retention(&shamir, "testdb", "main", "events").await;
    assert_eq!(policy.max_count, Some(5));
    assert_eq!(policy.max_age_secs, None);
    assert_eq!(policy.min_count, None);
}

/// Creating a table WITHOUT retention leaves the default CurrentOnly
/// policy (max_count == Some(0)) — the byte-identical pre-T3 path.
#[tokio::test]
async fn create_table_without_retention_is_current_only() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.create_table("ct", ddl::create_table("logs"));
    shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    let policy = table_retention(&shamir, "testdb", "main", "logs").await;
    assert_eq!(policy.max_count, Some(0), "default = CurrentOnly");
}

// ---------------------------------------------------------------------------
// SetRetention — on-the-fly policy change
// ---------------------------------------------------------------------------

/// `SetRetention` changes a live table's policy from CurrentOnly (the
/// default) to `max_count: 5`. The new policy is visible immediately
/// on the `MvccStore` (lock-free ArcSwap — no migration).
#[tokio::test]
async fn set_retention_changes_live_table_policy() {
    let shamir = setup_shamir().await;

    // The `users` table starts as CurrentOnly (no retention set).
    let before = table_retention(&shamir, "testdb", "main", "users").await;
    assert_eq!(before.max_count, Some(0), "default is CurrentOnly");

    // Change the policy on the fly.
    let mut b = Batch::new();
    b.id(1);
    b.set_retention(
        "sr",
        ddl::set_retention(
            "users",
            Retention {
                max_count: Some(5),
                ..Default::default()
            },
        )
        .repo("main")
        .hmac("direct-db-test")
        .build()
        .unwrap(),
    );
    let resp = shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(
        crate::admin_str::admin_get_str(&resp.results[&OpSlot(0)].records[0], 0),
        Some("users")
    );
    assert_eq!(
        crate::admin_bool::admin_get_bool(&resp.results[&OpSlot(0)].records[0], 2),
        Some(true)
    );

    // The live MvccStore now reports the new policy.
    let after = table_retention(&shamir, "testdb", "main", "users").await;
    assert_eq!(after.max_count, Some(5));
}

/// Repository retention DDL waits for repository write admission before
/// changing the live MVCC policy.
#[tokio::test]
async fn set_retention_waits_for_repository_write_admission() {
    let shamir = setup_shamir().await;
    let before = table_retention(&shamir, "testdb", "main", "users").await;
    assert_eq!(before.max_count, Some(0));

    let repo = shamir
        .get_db("testdb")
        .expect("db exists")
        .get_repo("main")
        .expect("repo exists");
    let permit = repo.write_domain().admit().await.unwrap();

    let mut batch = Batch::new();
    batch.id(1);
    batch.set_retention(
        "sr",
        ddl::set_retention(
            "users",
            Retention {
                max_count: Some(7),
                ..Default::default()
            },
        )
        .repo("main")
        .hmac("direct-db-test")
        .build()
        .unwrap(),
    );
    let request = batch.try_build().expect("batch request encoding");
    let mut execution = Box::pin(shamir.execute("testdb", &request));
    let waker = futures::task::noop_waker();
    let mut context = std::task::Context::from_waker(&waker);
    assert!(matches!(
        Future::poll(execution.as_mut(), &mut context),
        Poll::Pending
    ));
    assert_eq!(
        table_retention(&shamir, "testdb", "main", "users")
            .await
            .max_count,
        Some(0),
        "retention must not change before write admission"
    );

    drop(permit);
    let response = execution.await.unwrap();
    assert_eq!(
        crate::admin_bool::admin_get_bool(&response.results[&OpSlot(0)].records[0], 2),
        Some(true)
    );
    assert_eq!(
        table_retention(&shamir, "testdb", "main", "users")
            .await
            .max_count,
        Some(7)
    );
}

/// `SetRetention` with all three knobs round-trips and takes effect.
#[tokio::test]
async fn set_retention_full_policy() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.set_retention(
        "sr",
        ddl::set_retention(
            "users",
            Retention {
                max_age_secs: Some(86400),
                max_count: Some(1000),
                min_count: Some(10),
            },
        )
        .repo("main")
        .hmac("direct-db-test")
        .build()
        .unwrap(),
    );
    shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    let policy = table_retention(&shamir, "testdb", "main", "users").await;
    assert_eq!(policy.max_age_secs, Some(86400));
    assert_eq!(policy.max_count, Some(1000));
    assert_eq!(policy.min_count, Some(10));
}

// ---------------------------------------------------------------------------
// The policy is stored with the table
// ---------------------------------------------------------------------------

/// Reopen the system store; a just-dropped instance may still hold its locks.
#[cfg(feature = "fjall")]
async fn reopen(path: &std::path::Path) -> ShamirDb {
    for _ in 0..50 {
        match ShamirDb::init(SystemStoreConfig::Fjall(path.to_path_buf())).await {
            Ok(shamir) => return shamir,
            Err(error)
                if ["Cannot acquire lock", "already open", "Locked"]
                    .iter()
                    .any(|needle| error.to_string().contains(needle)) =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(error) => panic!("unexpected reopen error: {error}"),
        }
    }
    panic!("lock was not released within the retry window");
}

/// Both ways of setting a policy (at creation and later) outlive the process.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn retention_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let system = dir.path().join("system");
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(system.clone()))
            .await
            .unwrap();
        shamir.create_db("testdb").await.expect("create_db");
        let repo = RepoConfig::new("main", BoxRepoFactory::fjall_raw(dir.path().join("main")));
        shamir.add_repo("testdb", repo).await.expect("add_repo");

        let mut b = Batch::new();
        b.id(1);
        let capped = b.create_table(
            "capped",
            ddl::create_table("capped").retention(Retention {
                max_count: Some(5),
                ..Default::default()
            }),
        );
        let kept = b.create_table("kept", ddl::create_table("kept"));
        let set = b.set_retention(
            "sr",
            ddl::set_retention("kept", Retention::default())
                .repo("main")
                .hmac("direct-db-test")
                .build()
                .unwrap(),
        );
        b.after(&kept, &capped);
        b.after(&set, &kept);
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
        shamir.flush_all_waiting().await.unwrap();
    }

    let shamir = reopen(&system).await;
    let capped = table_retention(&shamir, "testdb", "main", "capped").await;
    assert_eq!(capped.max_count, Some(5));
    let kept = table_retention(&shamir, "testdb", "main", "kept").await;
    assert_eq!(kept, MvccRetention::keep_history());
}

#[tokio::test]
async fn retention_follows_a_renamed_table() {
    // A rename works on catalogued tables, so the repository goes through `ShamirDb`.
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let repo =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    shamir.add_repo("testdb", repo).await.expect("add_repo");

    let mut b = Batch::new();
    b.id(1);
    b.set_retention(
        "sr",
        ddl::set_retention("users", Retention::default())
            .repo("main")
            .hmac("direct-db-test")
            .build()
            .unwrap(),
    );
    shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    shamir
        .rename_table("testdb", "main", "users", "people")
        .await
        .expect("rename_table");

    let policy = table_retention(&shamir, "testdb", "main", "people").await;
    assert_eq!(policy, MvccRetention::keep_history());
}

/// A refused create leaves no table behind, which would keep no history.
#[tokio::test]
async fn create_table_with_invalid_retention_creates_nothing() {
    let shamir = setup_shamir().await;
    let mut b = Batch::new();
    b.id(1);
    b.create_table(
        "ct",
        ddl::create_table("events").retention(Retention {
            max_count: Some(1),
            min_count: Some(5),
            ..Default::default()
        }),
    );

    shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect_err("min_count above max_count must be refused");

    let db = shamir.get_db("testdb").expect("db exists");
    assert!(!db.has_table("main", "events"));
}

// ---------------------------------------------------------------------------
// Authorize-denied
// ---------------------------------------------------------------------------

/// A principal without `Manage` permission is denied `SetRetention`.
#[tokio::test]
async fn set_retention_denied_without_manage() {
    let shamir = setup_shamir().await;

    // Lock the database to owner-only (mode 0o700). The default owner
    // is the system; User(999) falls into "other" → no access bits.
    let mut b = Batch::new();
    b.id(1);
    let chown_h = b.chown(
        "chown",
        ddl::chown(ddl::res::database("testdb"), 1)
            .hmac("direct-db-test")
            .build()
            .unwrap(),
    );
    let chmod_h = b.chmod(
        "chmod",
        ddl::chmod(ddl::res::database("testdb"), 0o700)
            .hmac("direct-db-test")
            .build()
            .unwrap(),
    );
    b.after(&chmod_h, &chown_h);
    shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    // Non-owner tries SetRetention → access_denied.
    let mut b = Batch::new();
    b.id(2);
    b.set_retention(
        "sr",
        ddl::set_retention(
            "users",
            Retention {
                max_count: Some(5),
                ..Default::default()
            },
        )
        .repo("main")
        .hmac("direct-db-test")
        .build()
        .unwrap(),
    );
    let err = shamir
        .execute_as(
            Actor::User(999),
            "testdb",
            &b.try_build().expect("batch request encoding"),
        )
        .await
        .expect_err("User(999) must be denied SetRetention");
    assert_eq!(
        err.code(),
        Some("access_denied"),
        "expected code 'access_denied', got: {:?} ({})",
        err.code(),
        err
    );
}

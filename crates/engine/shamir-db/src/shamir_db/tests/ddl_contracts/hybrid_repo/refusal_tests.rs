//! Hybrid-repo refusal contracts: explicit `ENGINE 'hybrid'` without a
//! `data_root` must error clearly (never silently downgrade), unknown
//! engines must be rejected with a message naming every supported choice,
//! and `CreateRepoOp.path` must be rejected rather than silently ignored
//! (F-43 #851 / F-51 #862).
//!
//! Split out of the former `hybrid_repo_ddl_tests.rs` (layout cap); tests
//! are verbatim — including the describe-refusal assertions' siblings in
//! the restart files.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::CreateRepoOp;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::OpSlot;

use crate::ShamirDb;

/// `CREATE REPO ... ENGINE 'hybrid'` against a `ShamirDb` with NO
/// `data_root` (an in-memory-only home) must return a clear error — NOT a
/// silent `in_memory()` downgrade. Unlike the `fjall`/unspecified-engine
/// arm (which sensibly falls back to `in_memory()` when the caller didn't
/// insist on durability), an explicit `ENGINE 'hybrid'` request is an
/// explicit durability promise for the table config mirror, so silently
/// dropping it would be a correctness surprise.
#[tokio::test]
async fn hybrid_repo_without_data_root_errors_clearly() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("appdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("hyrepo").engine("hybrid"));
    let result = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await;

    assert!(
        result.is_err(),
        "hybrid engine with no data_root must fail, not silently downgrade to in_memory"
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("data_root") || err.contains("hybrid"),
        "error should clearly mention the missing data_root / hybrid engine, got: {err}"
    );

    // And the repo must NOT have been created at all.
    assert!(
        !shamir
            .get_db("appdb")
            .expect("db exists")
            .has_repo("hyrepo"),
        "repo must not exist after a failed hybrid create"
    );
}

/// The unsupported-engine error message must mention `hybrid` alongside
/// `in_memory`/`fjall` now that it's a real supported choice.
#[tokio::test]
async fn unsupported_engine_error_mentions_hybrid() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("appdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("badrepo").engine("bogus_engine"));
    let result = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await;

    assert!(result.is_err(), "unknown engine must be rejected");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("hybrid"),
        "unsupported-engine error should mention 'hybrid', got: {err}"
    );
    assert!(
        err.contains("in_memory") && err.contains("fjall"),
        "unsupported-engine error should still mention in_memory/fjall, got: {err}"
    );
}

/// F-43 (#851) / F-51 (#862) — `CreateRepoOp.path` must not be silently
/// ignored. The server ALWAYS resolves the on-disk repo directory itself
/// (`data_root/<db>/<repo>`), so a wire payload carrying an explicit `path`
/// must get a clear typed error rather than success-with-a-different-path.
/// The repo must NOT be created. (The Rust builder no longer exposes a
/// `.path(...)` setter — F-51 removed it because the server rejects it — so
/// this test crafts the raw wire DTO directly to exercise the server's
/// rejection arm.)
#[tokio::test]
async fn create_repo_with_explicit_path_is_rejected_not_silently_ignored() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("appdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    // The builder has no `.path(...)` setter (F-51); build the wire op
    // directly to prove the SERVER still rejects a supplied path.
    let op = BatchOp::CreateRepo(CreateRepoOp {
        create_repo: "pathrepo".to_string(),
        engine: None,
        path: Some("/somewhere/the/client/picked".to_string()),
        tables: Vec::new(),
        if_not_exists: false,
        durability: None,
    });
    b.create_repo("cr", op);
    let result = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await;

    let err = result.expect_err(
        "CREATE REPO with an explicit .path(...) must be rejected, not silently applied",
    );
    assert_eq!(
        err.code(),
        Some("unsupported_field"),
        "error should carry the 'unsupported_field' code, got: {err}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains("path") && msg.contains("data_root"),
        "error should mention 'path' and the server-resolved 'data_root' location, got: {msg}"
    );

    // And the repo must NOT have been created at all.
    assert!(
        !shamir
            .get_db("appdb")
            .expect("db exists")
            .has_repo("pathrepo"),
        "repo must not exist after a rejected path-supplied create"
    );
}

/// F-43 (#851) — regression: the common case (no `.path(...)`) is completely
/// unaffected — `CREATE REPO` still succeeds exactly as before.
#[tokio::test]
async fn create_repo_without_path_still_succeeds() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("appdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("goodrepo").engine("in_memory"));
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("CREATE REPO without .path(...) must still succeed");

    // create_repo payload order: created_repo, created, existed
    let shamir_query_types::read::QueryRecord::Result(
        shamir_query_types::write::DVal::Array(vals),
        None,
    ) = &resp.results[&OpSlot(0)].records[0]
    else {
        panic!("expected admin result array");
    };
    assert_eq!(
        vals.first(),
        Some(&shamir_query_types::write::DVal::String(
            "goodrepo".to_owned()
        ))
    );
    assert!(
        shamir
            .get_db("appdb")
            .expect("db exists")
            .has_repo("goodrepo"),
        "repo must exist after a successful no-path create"
    );
}

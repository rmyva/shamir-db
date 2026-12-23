//! Hybrid-repo schema-validator proof: a validator that survived a
//! restart must genuinely still be RUNNING post-restart (F-33 Step 5
//! #839), not merely present as inert metadata.
//!
//! Split out of the former `hybrid_repo_ddl_tests.rs` (layout cap); the
//! test is verbatim.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::write;
use shamir_query_types::read::OpSlot;

use crate::shamir_db::dict_scope::field_scope;

use crate::shamir_db::SystemStoreConfig;
use crate::ShamirDb;

use super::helpers::reinit_with_retry;

/// F-33 Step 5 (#839) — a schema validator that survived a hybrid-repo
/// restart must genuinely still be RUNNING post-restart, not merely present
/// as inert metadata: a write that violates it must be rejected, and a write
/// that satisfies it must succeed.
#[tokio::test]
async fn hybrid_repo_validator_genuinely_enforces_post_restart() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // === Session 1: CREATE REPO ... ENGINE 'hybrid' + a required-field schema ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("appdb").await.expect("create_db");

        let mut b = Batch::new();
        b.id(1);
        b.create_repo(
            "cr",
            ddl::create_repo("hyrepo")
                .engine("hybrid")
                .tables(["items"]),
        );
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        let scope = field_scope(&shamir, "appdb", "hyrepo", &["name"]).await;
        let mut b = Batch::new();
        b.id(2);
        b.set_table_schema(
            "sch",
            ddl::set_table_schema("items")
                .repo("hyrepo")
                .rules([ddl::field(["name"])
                    .string()
                    .required()
                    .build(scope.resolver.as_ref())
                    .unwrap()]),
        );
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
    }

    // === Session 2: reopen on the SAME meta path ===
    let shamir = reinit_with_retry(sys_path).await;

    // A write that VIOLATES the schema (missing the required "name" field)
    // must be rejected with a validation error, not merely have the rule
    // still listed in DescribeTable.
    let scope = field_scope(&shamir, "appdb", "hyrepo", &["name"]).await;
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    // The unknown spelling is refused at BUILD time now: the numeric
    // dictionary gate refuses any field the fixture dictionary does not
    // publish, before the wire ever carries it.
    let unknown_field = write::Insert::with_repo("hyrepo", "items").row(doc! {
        "other" => "value",
    });
    let build_refusal = unknown_field
        .build(scope.resolver.as_ref())
        .expect_err("an unregistered field spelling must be refused at build time");
    assert!(
        build_refusal.to_string().contains("other"),
        "build refusal must name the unknown spelling, got: {build_refusal}"
    );

    // An empty row passes the dictionary gate but the validator refuses the
    // missing required field post-restart.
    b.try_insert(
        "bad",
        write::Insert::with_repo("hyrepo", "items").row(doc! {}),
        scope.resolver.as_ref(),
    )
    .expect("insert build");
    let bad_result = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await;
    assert!(
        bad_result.is_err(),
        "insert missing the required field must be rejected post-restart"
    );
    let err = bad_result.unwrap_err().to_string();
    let name_id = scope
        .resolver
        .field("name")
        .expect("name is in the fixture scope")
        .get();
    assert!(
        err.contains(&format!("Validator rejected: 0/[{name_id}]: 86")),
        "error should carry the numeric typed fault (repo 0, field path, code 86), got: {err}"
    );

    // A write that SATISFIES the schema must succeed, proving the validator
    // is actively running (not just inert metadata).
    let mut b = Batch::new();
    b.id(4);
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "good",
        write::Insert::with_repo("hyrepo", "items").row(doc! {
            "name" => "widget",
        }),
        scope.resolver.as_ref(),
    )
    .expect("insert build");
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records.len(),
        1,
        "insert satisfying the schema must succeed post-restart"
    );
}

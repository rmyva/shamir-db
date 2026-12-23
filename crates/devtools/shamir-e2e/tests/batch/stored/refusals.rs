//! What the network still refuses: no permission, wrong HMAC, oversized and
//! inadmissible artifacts.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

use shamir_client::builder::ddl;
use shamir_query_types::batch::BatchOp;

use super::fixture::{assert_refused, module_b64, module_returning, run_as, Fixture};

/// Mirrors the admission defaults `max_module_bytes` and `max_source_bytes`.
const MAX_MODULE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SOURCE_BYTES: usize = 1024 * 1024;

fn create(name: &str, wasm: &str) -> BatchOp {
    ddl::create_function(name)
        .wasm(wasm)
        .build()
        .expect("create builder")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn function_refusals_without_permission_with_wrong_hmac_and_for_bad_artifacts() {
    let fixture = Fixture::boot("refusedfn").await;
    let module = module_returning(b"\xa3one");
    fixture.admin(create("kept", &module)).await;

    let ordinary = fixture.ordinary_client().await;
    for op in [
        create("denied", &module),
        ddl::check_function()
            .wasm(module.as_str())
            .build()
            .expect("check builder"),
        ddl::export_function("kept"),
        ddl::create_validator("denied_guard")
            .wasm(module.as_str())
            .build()
            .expect("validator builder"),
    ] {
        assert_refused(
            run_as(&ordinary, &fixture.db, op).await,
            "permission_denied",
        );
    }
    ordinary.close().await;

    let wrong_tag = "00".repeat(32);
    let replace = ddl::create_function("kept")
        .wasm(module.as_str())
        .replace()
        .hmac(wrong_tag.as_str())
        .build()
        .expect("replace builder");
    assert_refused(fixture.run(replace).await, "hmac_mismatch");
    let drop_op = ddl::drop_function("kept")
        .hmac(wrong_tag)
        .build()
        .expect("drop builder");
    assert_refused(fixture.run(drop_op).await, "hmac_mismatch");

    let oversized = STANDARD.encode(vec![0_u8; MAX_MODULE_BYTES + 1]);
    assert_refused(
        fixture.run(create("oversized", &oversized)).await,
        "invalid_request",
    );
    let long_source = ddl::create_function("long_source")
        .lang("shamir")
        .source(" ".repeat(MAX_SOURCE_BYTES + 1))
        .build()
        .expect("create builder");
    assert_refused(fixture.run(long_source).await, "invalid_request");

    // Admission refuses an import outside the host ABI.
    let foreign_import = module_b64(
        r#"(module
  (import "env" "escape" (func))
  (memory (export "memory") 1)
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 0))
  (func (export "shamir_call") (param i32 i32) (result i64) (i64.const 0)))"#,
    );
    assert_refused(
        fixture.run(create("foreign", &foreign_import)).await,
        "invalid_request",
    );

    for name in ["denied", "oversized", "long_source", "foreign"] {
        assert!(
            fixture
                .client
                .describe_function(&fixture.db, name)
                .await
                .is_err(),
            "refused function {name} must not exist"
        );
    }
    fixture.shutdown().await;
}

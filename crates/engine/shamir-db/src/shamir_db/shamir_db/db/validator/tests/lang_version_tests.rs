//! Audit 37.6(c): a stored `shamir` validator records the language version
//! it was compiled with; rows written before the field existed read as none.

use shamir_engine::function::LANGUAGE_VERSION;

use crate::shamir_db::shamir_db::ShamirDb;

const SHAMIR_SRC: &str = "@entry scalar five() -> i64 { return 5; }";

/// An identity-echo module (the shape of `admitted_refusal_tests`).
fn echo_wasm() -> Vec<u8> {
    wat::parse_str(
        r#"
        (module
          (memory (export "memory") 2)

          (global $bump (mut i32) (i32.const 1024))

          (func (export "shamir_alloc") (param $len i32) (result i32)
            (local $ptr i32)
            (local.set $ptr (global.get $bump))
            (global.set $bump (i32.add (global.get $bump) (local.get $len)))
            (local.get $ptr)
          )

          (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
            (i64.or
              (i64.shl
                (i64.extend_i32_u (local.get $ptr))
                (i64.const 32)
              )
              (i64.extend_i32_u (local.get $len))
            )
          )
        )
        "#,
    )
    .expect("wat")
}

#[tokio::test]
async fn shamir_validator_row_stamps_the_language_version() {
    let db = ShamirDb::init_memory().await.expect("init");
    db.create_validator_from_shamir_source("v", SHAMIR_SRC, false)
        .await
        .expect("create validator");

    let row = db
        .system_store()
        .load_validator("v")
        .await
        .expect("load validator")
        .expect("row exists");
    assert_eq!(row["lang"].as_str(), Some("shamir"));
    assert_eq!(
        row["lang_version"].as_i64(),
        Some(i64::from(LANGUAGE_VERSION))
    );
}

#[tokio::test]
async fn wasm_validator_row_has_no_language_version() {
    let db = ShamirDb::init_memory().await.expect("init");
    let wasm = echo_wasm();
    db.create_validator_from_wasm("v", &wasm, false)
        .await
        .expect("create validator");

    let row = db
        .system_store()
        .load_validator("v")
        .await
        .expect("load validator")
        .expect("row exists");
    assert_eq!(row["lang_version"].as_i64(), None);
}

#[tokio::test]
async fn replacing_a_shamir_validator_with_wasm_drops_the_language_version() {
    let db = ShamirDb::init_memory().await.expect("init");
    db.create_validator_from_shamir_source("v", SHAMIR_SRC, false)
        .await
        .expect("create validator");
    db.create_validator_from_wasm("v", &echo_wasm(), true)
        .await
        .expect("replace with wasm");

    let row = db
        .system_store()
        .load_validator("v")
        .await
        .expect("load validator")
        .expect("row exists");
    assert_eq!(row["lang"].as_str(), Some("wasm"));
    assert_eq!(row["lang_version"].as_i64(), None);
}

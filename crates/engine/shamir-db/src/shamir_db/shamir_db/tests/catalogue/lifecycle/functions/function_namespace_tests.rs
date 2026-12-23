//! Function-namespace protection tests (rv_db_bba04407) and catalogue
//! metadata-recovery registration gating.

use super::super::helpers::{TEST_WASM, TEST_WASM_REPLACEMENT};
use crate::access::{Action, Actor, ResourceMeta, ResourcePath};
use crate::shamir_db::shamir_db::catalog::with_checked_function_metadata;
use crate::shamir_db::{FunctionSource, ShamirDb};
use shamir_engine::function::CreateFunctionOptions;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

#[tokio::test]
async fn malformed_later_metadata_prevents_recovery_registration() {
    let mut good = new_map();
    good.insert("name".into(), QueryValue::Str("first".into()));
    let mut bad = new_map();
    bad.insert("name".into(), QueryValue::Str("second".into()));
    bad.insert("security".into(), QueryValue::Int(1));
    let records = [QueryValue::Map(good), QueryValue::Map(bad)];
    let registry = shamir_engine::function::FunctionRegistry::new();
    let result = with_checked_function_metadata(&records, |metadata| async {
        for (record, _) in records.iter().zip(metadata) {
            registry
                .register(
                    record["name"].as_str().unwrap(),
                    std::sync::Arc::new(shamir_engine::function::Argon2idFunction),
                )
                .unwrap();
        }
    })
    .await;
    assert!(result.unwrap_err().to_string().contains("catalogue row 1"));
    assert!(!registry.contains("first"));
    assert!(!registry.contains("second"));
}

#[tokio::test]
async fn rv_db_bba04407_namespace_create_cannot_replace_private_function() {
    let db = ShamirDb::init_memory().await.unwrap();
    let wasm = wat::parse_str(TEST_WASM).unwrap();
    let owner = Actor::User(41);
    db.create_function_from_wasm_as("private_owned", &wasm, false, owner.clone())
        .await
        .unwrap();
    db.set_resource_meta(
        &ResourcePath::function("private_owned"),
        &ResourceMeta {
            owner: owner.clone(),
            group: Some(7),
            mode: 0o740,
        },
    )
    .await
    .unwrap();
    let before = db
        .system_store()
        .load_function("private_owned")
        .await
        .unwrap()
        .unwrap();
    assert!(db
        .authorize_access(
            &Actor::User(99),
            &ResourcePath::FunctionNamespace,
            Action::Create,
        )
        .await
        .is_ok());
    assert!(db
        .authorize_access(
            &Actor::User(99),
            &ResourcePath::function("private_owned"),
            Action::Write,
        )
        .await
        .is_err());
    assert!(db
        .create_function_with_opts_as(
            "private_owned",
            FunctionSource::Wasm(&wasm),
            CreateFunctionOptions {
                replace: true,
                ..CreateFunctionOptions::default()
            },
            Actor::User(99),
        )
        .await
        .is_err());
    let after = db
        .system_store()
        .load_function("private_owned")
        .await
        .unwrap()
        .unwrap();
    let expected = ResourceMeta {
        owner: owner.clone(),
        group: Some(7),
        mode: 0o740,
    };
    assert_eq!(ResourceMeta::from_record(&after), expected);
    assert_eq!(before["wasm_b64"], after["wasm_b64"]);
    let replacement_wasm = wat::parse_str(TEST_WASM_REPLACEMENT).unwrap();
    db.create_function_from_wasm_as("private_owned", &replacement_wasm, true, owner.clone())
        .await
        .unwrap();
    let replaced = db
        .system_store()
        .load_function("private_owned")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ResourceMeta::from_record(&replaced),
        ResourceMeta {
            owner,
            group: Some(7),
            mode: 0o740,
        }
    );
    assert_ne!(before["wasm_b64"], replaced["wasm_b64"]);
}

#[tokio::test]
async fn rv_db_bba04407_live_builtin_cannot_be_durably_replaced() {
    let db = ShamirDb::init_memory().await.unwrap();
    let wasm = wat::parse_str(TEST_WASM).unwrap();
    let name = "argon2id";
    assert!(db.functions().contains(name));
    assert!(db
        .create_function_with_opts_as(
            name,
            FunctionSource::Wasm(&wasm),
            CreateFunctionOptions {
                replace: true,
                ..CreateFunctionOptions::default()
            },
            Actor::System,
        )
        .await
        .is_err());
    assert!(db
        .system_store()
        .load_function(name)
        .await
        .unwrap()
        .is_none());
}

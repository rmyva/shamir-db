use std::rc::Rc;

use crate::table::tests::write::record_mutation::execution::shared::write_exec_tests::*;
use crate::table::tests::write::support::dict_scope;
use shamir_query_builder::val::*;
use shamir_query_builder::write::{self, doc};

// ============================================================================
// Computed write values ("установка знаний" via inline $fn)
// ============================================================================

#[tokio::test]
async fn test_insert_computed_field_lowercase() {
    let (table, repo) = setup_empty_table().await;

    // email_norm = strings/lower(email), evaluated at write time.
    let scope = dict_scope(&table, &["email", "email_norm"]).await;
    let op = write::insert("users")
        .row(
            doc()
                .set("email", "Alice@Example.COM")
                .unwrap()
                .set(
                    "email_norm",
                    func("strings/lower", [col(scope.as_ref(), "email").unwrap()]),
                )
                .unwrap(),
        )
        .build(scope.as_ref())
        .unwrap();

    let result = insert_via_tx(&repo, &table, &op, true).await.unwrap();
    assert_eq!(result.affected, 1);
    // The literal field is untouched; the computed field holds the result.
    assert_eq!(
        result.records[0].get_value_owned("email"),
        Some(shamir_types::types::value::QueryValue::Str(
            "Alice@Example.COM".to_string()
        ))
    );
    assert_eq!(
        result.records[0].get_value_owned("email_norm"),
        Some(shamir_types::types::value::QueryValue::Str(
            "alice@example.com".to_string()
        ))
    );
}

#[tokio::test]
async fn test_set_computed_field() {
    let (table, repo) = setup_empty_table().await;

    let scope = dict_scope(&table, &["email", "email_norm"]).await;
    let op = write::upsert("users")
        .scoped(Rc::clone(&scope))
        .key(doc().set("email", "x@y.z").unwrap())
        .value(
            doc()
                .set("email", "X@Y.Z")
                .unwrap()
                .set(
                    "email_norm",
                    func("strings/lower", [col(scope.as_ref(), "email").unwrap()]),
                )
                .unwrap(),
        )
        .build()
        .unwrap();

    let result = set_via_tx(&repo, &table, &op).await.unwrap();
    assert_eq!(
        result.records[0].get_value_owned("email_norm"),
        Some(shamir_types::types::value::QueryValue::Str(
            "x@y.z".to_string()
        ))
    );
}

#[tokio::test]
async fn test_insert_computed_unknown_function_fails_closed() {
    let (table, repo) = setup_empty_table().await;

    let scope = dict_scope(&table, &["x"]).await;
    let op = write::insert("users")
        .row(doc().set("x", func("strings/does_not_exist", [])).unwrap())
        .build(scope.as_ref())
        .unwrap();

    // A broken computed value aborts the write rather than storing garbage.
    assert!(insert_via_tx(&repo, &table, &op, true).await.is_err());
}

#[tokio::test]
async fn test_insert_computed_bad_ref_fails_closed() {
    let (table, _repo) = setup_empty_table().await;

    // The unresolvable ref is a typed dictionary refusal at lowering time —
    // no op can even be produced, so nothing reaches the write path.
    let scope = dict_scope(&table, &["y"]).await;
    assert!(
        col(scope.as_ref(), "missing_field").is_err(),
        "bad ref must fail closed as a dictionary refusal"
    );
}

// ============================================================================
// W3d-2: non-tx SET reroute parity (implicit-tx path)
// ============================================================================

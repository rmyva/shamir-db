//! Tests for List ops and list functions / validators / folders.

use crate::ddl;

use crate::ddl::tests::helpers::{expect_variant, roundtrip};

// ============================================================================
// List operations
// ============================================================================

#[test]
fn list_databases_wire() {
    let op = ddl::list_databases();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(l, shamir_query_types::admin::ListOp::Databases);
    assert!(op.is_admin());
}

#[test]
fn list_repos_wire() {
    let op = ddl::list_repos();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(l, shamir_query_types::admin::ListOp::Repos);
}

#[test]
fn list_tables_wire() {
    let op = ddl::list_tables().build();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(
        l,
        shamir_query_types::admin::ListOp::Tables {
            repo: "main".to_string(),
        }
    );
}

#[test]
fn list_tables_custom_repo() {
    let op = ddl::list_tables().repo("hot").build();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(
        l,
        shamir_query_types::admin::ListOp::Tables {
            repo: "hot".to_string(),
        }
    );
}

#[test]
fn list_indexes_wire() {
    let op = ddl::list_indexes("users").build();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(
        l,
        shamir_query_types::admin::ListOp::Indexes {
            table: "users".to_string(),
            repo: "main".to_string(),
        }
    );
}

#[test]
fn list_users_wire() {
    let op = ddl::list_users();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(l, shamir_query_types::admin::ListOp::Users);
}

// ============================================================================
// list functions / validators / function_folders
// ============================================================================

#[test]
fn list_functions_wire() {
    let op = ddl::list_functions().build();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(
        l,
        shamir_query_types::admin::ListOp::Functions { folder: None }
    );
    assert!(op.is_admin());
}

#[test]
fn list_functions_with_folder_wire() {
    let op = ddl::list_functions().folder("math").build();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(
        l,
        shamir_query_types::admin::ListOp::Functions {
            folder: Some("math".to_string()),
        }
    );
}

#[test]
fn list_all_validators_wire() {
    let op = ddl::list_all_validators();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(l, shamir_query_types::admin::ListOp::Validators);
    assert!(op.is_admin());
}

#[test]
fn list_function_folders_wire() {
    let op = ddl::list_function_folders().build();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(
        l,
        shamir_query_types::admin::ListOp::FunctionFolders { parent: None }
    );
    assert!(op.is_admin());
}

#[test]
fn list_function_folders_with_parent_wire() {
    let op = ddl::list_function_folders().parent("alpha").build();
    let l = expect_variant!(roundtrip(&op), List);
    assert_eq!(
        l,
        shamir_query_types::admin::ListOp::FunctionFolders {
            parent: Some("alpha".to_string()),
        }
    );
}

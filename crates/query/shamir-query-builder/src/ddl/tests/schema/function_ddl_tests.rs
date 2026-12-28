//! Tests for Function DDL, Validator DDL, Function folder DDL, and Batch composition.

use shamir_query_types::WriteOp;

use shamir_query_types::admin::{
    AlterFunctionOp, CheckFunctionOp, CheckFunctionSpec, DescribeFunctionOp, ExportFunctionOp,
};
use shamir_query_types::batch::BatchOp;

use crate::ddl;
use crate::write::BuilderError;

use crate::ddl::tests::helpers::{expect_variant, roundtrip};

use shamir_query_types::read::{FieldId, OpSlot};
use std::rc::Rc;

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl crate::dict::FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, crate::dict::DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn crate::dict::FieldResolver> {
    Rc::new(TestDict)
}

// ============================================================================
// Function DDL
// ============================================================================

#[test]
fn create_function_from_source_wire() {
    let op = ddl::create_function("my_fn")
        .source("shamir", "pub fn main() {}")
        .build()
        .unwrap();
    let f = expect_variant!(roundtrip(&op), CreateFunction);
    assert_eq!(f.create_function, "my_fn");
    assert_eq!(f.source.as_deref(), Some("pub fn main() {}"));
    assert_eq!(f.lang.as_deref(), Some("shamir"));
    assert_eq!(f.wasm, None);
    assert!(!f.replace);
    assert!(op.is_admin());
}

#[test]
fn create_function_from_wasm_with_replace() {
    let op = ddl::create_function("my_fn")
        .wasm("AQIDBA==")
        .replace()
        .hmac("abc")
        .build()
        .unwrap();
    let f = expect_variant!(roundtrip(&op), CreateFunction);
    assert_eq!(f.create_function, "my_fn");
    assert_eq!(f.wasm.as_deref(), Some("AQIDBA=="));
    assert!(f.replace);
    assert_eq!(f.source, None);
}

#[test]
fn drop_function_wire() {
    let op = ddl::drop_function("my_fn").hmac("abc").build().unwrap();
    let f = expect_variant!(roundtrip(&op), DropFunction);
    assert_eq!(f.drop_function, "my_fn");
    assert!(!f.if_exists);
    assert_eq!(f.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn rename_function_wire() {
    let op = ddl::rename_function("old_fn", "new_fn");
    let f = expect_variant!(roundtrip(&op), RenameFunction);
    assert_eq!(f.rename_function, "old_fn");
    assert_eq!(f.to, "new_fn");
    assert!(op.is_admin());
}

// ============================================================================
// Validator DDL
// ============================================================================

#[test]
fn create_validator_from_source_wire() {
    let op = ddl::create_validator("v_age")
        .source("shamir", "pub fn validate() {}")
        .build()
        .unwrap();
    let v = expect_variant!(roundtrip(&op), CreateValidator);
    assert_eq!(v.create_validator, "v_age");
    assert_eq!(v.source.as_deref(), Some("pub fn validate() {}"));
    assert_eq!(v.lang.as_deref(), Some("shamir"));
    assert_eq!(v.wasm, None);
    assert!(!v.replace);
    assert!(op.is_admin());
}

#[test]
fn create_validator_from_wasm_replace() {
    let op = ddl::create_validator("v_age")
        .wasm("AQIDBA==")
        .replace()
        .hmac("abc")
        .build()
        .unwrap();
    let v = expect_variant!(roundtrip(&op), CreateValidator);
    assert_eq!(v.create_validator, "v_age");
    assert_eq!(v.wasm.as_deref(), Some("AQIDBA=="));
    assert!(v.replace);
}

#[test]
fn drop_validator_wire() {
    let op = ddl::drop_validator("v_age").hmac("abc").build().unwrap();
    let v = expect_variant!(roundtrip(&op), DropValidator);
    assert_eq!(v.drop_validator, "v_age");
    assert!(!v.if_exists);
    assert_eq!(v.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn rename_validator_wire() {
    let op = ddl::rename_validator("v_old", "v_new");
    let v = expect_variant!(roundtrip(&op), RenameValidator);
    assert_eq!(v.rename_validator, "v_old");
    assert_eq!(v.to, "v_new");
    assert!(op.is_admin());
}

#[test]
fn bind_validator_wire() {
    let op = ddl::bind_validator("v_age", "users")
        .db("testdb")
        .repo("main")
        .ops([WriteOp::Insert, WriteOp::Update])
        .priority(1500)
        .build();
    let v = expect_variant!(roundtrip(&op), BindValidator);
    assert_eq!(v.bind_validator, "v_age");
    assert_eq!(v.db, "testdb");
    assert_eq!(v.repo, "main");
    assert_eq!(v.table, "users");
    assert_eq!(v.ops, vec![WriteOp::Insert, WriteOp::Update]);
    assert_eq!(v.priority, 1500);
    assert!(op.is_admin());
}

#[test]
fn unbind_validator_wire() {
    let op = ddl::unbind_validator("v_age", "users").db("testdb").build();
    let v = expect_variant!(roundtrip(&op), UnbindValidator);
    assert_eq!(v.unbind_validator, "v_age");
    assert_eq!(v.db, "testdb");
    assert_eq!(v.repo, "main");
    assert_eq!(v.table, "users");
    assert!(op.is_admin());
}

#[test]
fn list_validators_wire() {
    let op = ddl::list_validators("users")
        .db("testdb")
        .repo("hot")
        .build();
    let v = expect_variant!(roundtrip(&op), ListValidators);
    assert_eq!(v.list_validators, "users");
    assert_eq!(v.db, "testdb");
    assert_eq!(v.repo, "hot");
    assert!(op.is_admin());
}

// ============================================================================
// Function folder DDL
// ============================================================================

#[test]
fn create_function_folder_wire() {
    let op = ddl::create_function_folder(["reports", "daily"]);
    let f = expect_variant!(roundtrip(&op), CreateFunctionFolder);
    assert_eq!(f.create_function_folder, vec!["reports", "daily"]);
    assert!(op.is_admin());
}

#[test]
fn create_function_folder_single_segment() {
    let op = ddl::create_function_folder(["utils"]);
    let f = expect_variant!(roundtrip(&op), CreateFunctionFolder);
    assert_eq!(f.create_function_folder, vec!["utils"]);
}

// ============================================================================
// Batch composition — builders pass through Batch::op()
// ============================================================================

#[test]
fn builder_composes_with_batch() {
    let mut batch = crate::batch::Batch::new();
    batch.id(1);
    batch.op("db", ddl::create_db("mydb"));
    batch.op("repo", ddl::create_repo("main").engine("in_memory"));
    batch.op("tbl", ddl::create_table("users"));
    batch.op(
        "idx",
        ddl::create_index("email_idx", "users")
            .unique_index(scope().as_ref(), vec![vec!["email".to_string()]])
            .expect("typed unique index builds"),
    );
    let req = batch.build();
    assert_eq!(req.queries.len(), 4);
    // FK1: aliases are presentation-only — entries are indexed by typed
    // `OpSlot` in declaration order (db→0, repo→1, tbl→2, idx→3).
    for slot in 0..4u64 {
        assert!(
            req.queries[&OpSlot(slot)].op.is_admin(),
            "slot {slot} must carry the admin op"
        );
    }
}

// ============================================================================
// Function wire ops — describe / export / alter / check
// ============================================================================

#[test]
fn describe_function_produces_op() {
    let op = ddl::describe_function("my_fn");
    assert_eq!(
        op,
        BatchOp::DescribeFunction(DescribeFunctionOp {
            describe_function: "my_fn".to_string(),
        })
    );
    assert!(op.is_admin());
}

#[test]
fn export_function_produces_op() {
    let op = ddl::export_function("my_fn");
    assert_eq!(
        op,
        BatchOp::ExportFunction(ExportFunctionOp {
            export_function: "my_fn".to_string(),
        })
    );
    assert!(op.is_admin());
}

#[test]
fn alter_function_produces_op() {
    let op = ddl::alter_function("my_fn", "never");
    assert_eq!(
        op,
        BatchOp::AlterFunction(AlterFunctionOp {
            alter_function: "my_fn".to_string(),
            optimize: "never".to_string(),
        })
    );
    assert!(op.is_admin());
}

#[test]
fn check_function_from_wasm_produces_op() {
    let op = ddl::check_function()
        .lang("wasm")
        .wasm("AQIDBA==")
        .optimize("auto")
        .build()
        .unwrap();
    assert_eq!(
        op,
        BatchOp::CheckFunction(CheckFunctionOp {
            check_function: CheckFunctionSpec {
                lang: Some("wasm".to_string()),
                wasm: Some("AQIDBA==".to_string()),
                source: None,
                optimize: Some("auto".to_string()),
            },
        })
    );
    assert!(op.is_admin());
}

#[test]
fn check_function_from_source_produces_op() {
    let op = ddl::check_function()
        .source("shamir", "pub fn main() {}")
        .build()
        .unwrap();
    assert_eq!(
        op,
        BatchOp::CheckFunction(CheckFunctionOp {
            check_function: CheckFunctionSpec {
                lang: Some("shamir".to_string()),
                wasm: None,
                source: Some("pub fn main() {}".to_string()),
                optimize: None,
            },
        })
    );
    assert!(op.is_admin());
}

#[test]
fn check_function_rejects_both_wasm_and_source() {
    let err = ddl::check_function()
        .wasm("AQIDBA==")
        .source("shamir", "pub fn main() {}")
        .build()
        .unwrap_err();
    assert_eq!(err, BuilderError::ConflictingFunctionPayload);
}

#[test]
fn check_function_rejects_missing_payload() {
    let err = ddl::check_function().build().unwrap_err();
    assert_eq!(err, BuilderError::ConflictingFunctionPayload);
}

#[test]
fn create_function_rejects_wasm_lang_without_wasm() {
    let err = ddl::create_function("my_fn")
        .lang("wasm")
        .build()
        .unwrap_err();
    assert_eq!(err, BuilderError::InvalidFunctionLang);
}

#[test]
fn check_function_rejects_wasm_lang_without_wasm() {
    let err = ddl::check_function()
        .source("shamir", "pub fn main() {}")
        .lang("wasm")
        .build()
        .unwrap_err();
    assert_eq!(err, BuilderError::InvalidFunctionLang);
}

#[test]
fn create_function_lang_and_optimize_set() {
    let op = ddl::create_function("my_fn")
        .wasm("AQIDBA==")
        .lang("wasm")
        .optimize("never")
        .build()
        .unwrap();
    match op {
        BatchOp::CreateFunction(op) => {
            assert_eq!(op.lang, Some("wasm".to_string()));
            assert_eq!(op.optimize, Some("never".to_string()));
        }
        other => panic!("expected CreateFunction, got {other:?}"),
    }
}

#[test]
fn create_function_lang_and_optimize_default_absent() {
    let op = ddl::create_function("my_fn")
        .wasm("AQIDBA==")
        .build()
        .unwrap();
    match op {
        BatchOp::CreateFunction(op) => {
            assert_eq!(op.lang, None);
            assert_eq!(op.optimize, None);
        }
        other => panic!("expected CreateFunction, got {other:?}"),
    }
}

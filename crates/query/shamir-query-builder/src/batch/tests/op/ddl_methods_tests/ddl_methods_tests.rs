use std::rc::Rc;

use shamir_query_types::admin::GroupRef;
use shamir_query_types::read::FieldId;

use crate::batch::Batch;
use crate::ddl;
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;

// ── dictionary scope ────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> shamir_query_types::read::FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

/// Helper: build two batches — one using the first-class DDL method, one using
/// `b.op()` — and assert their wire shapes are identical via msgpack round-trip.
fn assert_same_wire(first_class: impl FnOnce(&mut Batch), escape_hatch: impl FnOnce(&mut Batch)) {
    let mut b1 = Batch::new();
    first_class(&mut b1);
    let r1 = b1.build();

    let mut b2 = Batch::new();
    escape_hatch(&mut b2);
    let r2 = b2.build();

    assert_eq!(r1, r2);
}

// ============================================================================
// 1. create_table
// ============================================================================

#[test]
fn ddl_create_table_matches_op() {
    assert_same_wire(
        |b| {
            b.create_table("mk", ddl::create_table("users").repo("main"));
        },
        |b| {
            b.op("mk", ddl::create_table("users").repo("main"));
        },
    );
}

// ============================================================================
// 2. create_index
// ============================================================================

#[test]
fn ddl_create_index_matches_op() {
    assert_same_wire(
        |b| {
            b.create_index(
                "idx",
                ddl::create_index("email_idx", "users")
                    .repo("main")
                    .unique_index(scope().as_ref(), vec![vec!["email".to_string()]])
                    .expect("typed unique index builds"),
            );
        },
        |b| {
            b.op(
                "idx",
                ddl::create_index("email_idx", "users")
                    .repo("main")
                    .unique_index(scope().as_ref(), vec![vec!["email".to_string()]])
                    .expect("typed unique index builds"),
            );
        },
    );
}

// ============================================================================
// 3. create_function
// ============================================================================

#[test]
fn ddl_create_function_matches_op() {
    assert_same_wire(
        |b| {
            b.create_function(
                "fn",
                ddl::create_function("my_fn")
                    .source("fn main(){}")
                    .build()
                    .unwrap(),
            );
        },
        |b| {
            b.op(
                "fn",
                ddl::create_function("my_fn")
                    .source("fn main(){}")
                    .build()
                    .unwrap(),
            );
        },
    );
}

// ============================================================================
// 4. create_validator + bind_validator
// ============================================================================

#[test]
fn ddl_create_validator_matches_op() {
    assert_same_wire(
        |b| {
            b.create_validator(
                "val",
                ddl::create_validator("check").wasm("AAAA").build().unwrap(),
            );
        },
        |b| {
            b.op(
                "val",
                ddl::create_validator("check").wasm("AAAA").build().unwrap(),
            );
        },
    );
}

#[test]
fn ddl_bind_validator_matches_op() {
    assert_same_wire(
        |b| {
            b.bind_validator(
                "bind",
                ddl::bind_validator("check", "users")
                    .repo("main")
                    .ops([ddl::WriteOp::Insert])
                    .priority(5000),
            );
        },
        |b| {
            b.op(
                "bind",
                ddl::bind_validator("check", "users")
                    .repo("main")
                    .ops([ddl::WriteOp::Insert])
                    .priority(5000),
            );
        },
    );
}

// ============================================================================
// 5. chmod
// ============================================================================

#[test]
fn ddl_chmod_matches_op() {
    assert_same_wire(
        |b| {
            b.chmod(
                "perm",
                ddl::chmod(ddl::res::table("app", "main", "users"), 0o750)
                    .hmac("cafe")
                    .build()
                    .unwrap(),
            );
        },
        |b| {
            b.op(
                "perm",
                ddl::chmod(ddl::res::table("app", "main", "users"), 0o750)
                    .hmac("cafe")
                    .build()
                    .unwrap(),
            );
        },
    );
}

// ============================================================================
// 6. create_user
// ============================================================================

#[test]
fn ddl_create_user_matches_op() {
    assert_same_wire(
        |b| {
            b.create_user(
                "usr",
                ddl::create_user("alice", "s3cret")
                    .roles(["admin"])
                    .hmac("beef")
                    .build()
                    .unwrap(),
            );
        },
        |b| {
            b.op(
                "usr",
                ddl::create_user("alice", "s3cret")
                    .roles(["admin"])
                    .hmac("beef")
                    .build()
                    .unwrap(),
            );
        },
    );
}

// ============================================================================
// 7. create_group + add_group_member
// ============================================================================

#[test]
fn ddl_create_group_matches_op() {
    assert_same_wire(
        |b| {
            b.create_group(
                "grp",
                ddl::create_group("devs").hmac("f00d").build().unwrap(),
            );
        },
        |b| {
            b.op(
                "grp",
                ddl::create_group("devs").hmac("f00d").build().unwrap(),
            );
        },
    );
}

#[test]
fn ddl_add_group_member_matches_op() {
    assert_same_wire(
        |b| {
            b.add_group_member(
                "add",
                ddl::add_group_member(
                    GroupRef::Name {
                        name: "devs".into(),
                    },
                    42,
                )
                .hmac("5eed")
                .build()
                .unwrap(),
            );
        },
        |b| {
            b.op(
                "add",
                ddl::add_group_member(
                    GroupRef::Name {
                        name: "devs".into(),
                    },
                    42,
                )
                .hmac("5eed")
                .build()
                .unwrap(),
            );
        },
    );
}

// ============================================================================
// 8. start_migration
// ============================================================================

#[test]
fn ddl_start_migration_matches_op() {
    assert_same_wire(
        |b| {
            b.start_migration(
                "mig",
                ddl::start_migration("events", "archive", "fjall")
                    .hmac("d00d")
                    .build()
                    .unwrap(),
            );
        },
        |b| {
            b.op(
                "mig",
                ddl::start_migration("events", "archive", "fjall")
                    .hmac("d00d")
                    .build()
                    .unwrap(),
            );
        },
    );
}

// ============================================================================
// 9. access_tree
// ============================================================================

#[test]
fn ddl_access_tree_matches_op() {
    assert_same_wire(
        |b| {
            b.access_tree("tree", ddl::access_tree().depth(3));
        },
        |b| {
            b.op("tree", ddl::access_tree().depth(3));
        },
    );
}

// ============================================================================
// 10. list_databases
// ============================================================================

#[test]
fn ddl_list_databases_matches_op() {
    assert_same_wire(
        |b| {
            b.list_databases("dbs", ddl::list_databases());
        },
        |b| {
            b.op("dbs", ddl::list_databases());
        },
    );
}

// ============================================================================
// End-to-end: mixed DDL + DML batch
// ============================================================================

#[test]
fn mixed_ddl_and_dml_batch() {
    // Build via first-class methods
    let mut b1 = Batch::named("setup");
    b1.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    b1.create_index(
        "mk_idx",
        ddl::create_index("email_idx", "users")
            .repo("main")
            .unique_index(scope().as_ref(), vec![vec!["email".to_string()]])
            .expect("typed unique index builds"),
    );
    b1.chmod(
        "perm",
        ddl::chmod(ddl::res::table("app", "main", "users"), 0o750)
            .hmac("cafe")
            .build()
            .unwrap(),
    );
    b1.try_query("q", q("users").select(["id"])).unwrap();

    // Build via escape hatch
    let mut b2 = Batch::named("setup");
    b2.op("mk_tbl", ddl::create_table("users").repo("main"));
    b2.op(
        "mk_idx",
        ddl::create_index("email_idx", "users")
            .repo("main")
            .unique_index(scope().as_ref(), vec![vec!["email".to_string()]])
            .expect("typed unique index builds"),
    );
    b2.op(
        "perm",
        ddl::chmod(ddl::res::table("app", "main", "users"), 0o750)
            .hmac("cafe")
            .build()
            .unwrap(),
    );
    b2.try_query("q", q("users").select(["id"])).unwrap();

    let r1 = b1.build();
    let r2 = b2.build();
    assert_eq!(r1, r2);

    // Verify structure: 4 entries, all return_result = true.
    assert_eq!(r1.queries.len(), 4);
    for entry in r1.queries.values() {
        assert!(entry.return_result);
    }
}

// ============================================================================
// Handle is returned and usable
// ============================================================================

#[test]
fn ddl_methods_return_handle() {
    let mut b = Batch::new();
    let h = b.create_table("mk_tbl", ddl::create_table("users"));
    assert_eq!(h.alias(), "mk_tbl");
}

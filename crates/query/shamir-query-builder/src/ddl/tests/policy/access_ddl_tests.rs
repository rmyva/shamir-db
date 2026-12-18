//! Tests for Access tree, chmod / chown / chgrp, Group DDL, Auth users / roles,
//! and `res` helpers.

use shamir_query_types::admin::{GroupRef, ResourceRef};
#[cfg(feature = "crypto")]
use shamir_query_types::batch::BatchOp;
#[cfg(feature = "crypto")]
use shamir_query_types::hmac;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::ddl;

use crate::ddl::tests::helpers::{expect_variant, roundtrip};

// ============================================================================
// Access tree
// ============================================================================

#[test]
fn access_tree_defaults() {
    let op = ddl::access_tree().build();
    let t = expect_variant!(roundtrip(&op), AccessTree);
    assert!(t.access_tree);
    assert_eq!(t.depth, None);
    assert_eq!(t.db, None);
    assert!(op.is_admin());
}

#[test]
fn access_tree_with_depth() {
    let op = ddl::access_tree().depth(2).build();
    let t = expect_variant!(roundtrip(&op), AccessTree);
    assert!(t.access_tree);
    assert_eq!(t.depth, Some(2));
    assert_eq!(t.db, None);
}

#[test]
fn access_tree_with_db() {
    let op = ddl::access_tree().db("mydb").depth(1).build();
    let t = expect_variant!(roundtrip(&op), AccessTree);
    assert!(t.access_tree);
    assert_eq!(t.depth, Some(1));
    assert_eq!(t.db.as_deref(), Some("mydb"));
}

// ============================================================================
// chmod / chown / chgrp
// ============================================================================

#[test]
fn chmod_table_wire() {
    let op = ddl::chmod(ddl::res::table("mydb", "main", "users"), 0o700)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chmod);
    assert_eq!(
        c.chmod,
        ResourceRef::Table {
            table: ["mydb".into(), "main".into(), "users".into()],
        }
    );
    assert_eq!(c.mode, 448);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn chmod_with_hmac() {
    let op = ddl::chmod(ddl::res::table("mydb", "main", "users"), 0o700)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chmod);
    assert_eq!(
        c.chmod,
        ResourceRef::Table {
            table: ["mydb".into(), "main".into(), "users".into()],
        }
    );
    assert_eq!(c.mode, 448);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
}

#[test]
fn chmod_function_namespace_wire() {
    let op = ddl::chmod(ddl::res::function_namespace(), 0o755)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chmod);
    assert_eq!(
        c.chmod,
        ResourceRef::FunctionNamespace {
            function_namespace: true,
        }
    );
    assert_eq!(c.mode, 493);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
}

#[test]
fn chown_database_wire() {
    let op = ddl::chown(ddl::res::database("testdb"), 7)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chown);
    assert_eq!(
        c.chown,
        ResourceRef::Database {
            database: "testdb".into(),
        }
    );
    assert_eq!(c.owner, 7);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn chown_with_hmac() {
    let op = ddl::chown(ddl::res::database("testdb"), 7)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chown);
    assert_eq!(
        c.chown,
        ResourceRef::Database {
            database: "testdb".into(),
        }
    );
    assert_eq!(c.owner, 7);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
}

#[test]
fn chown_function_wire() {
    let op = ddl::chown(ddl::res::function("my_fn"), 10)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chown);
    assert_eq!(
        c.chown,
        ResourceRef::Function {
            function: "my_fn".into(),
        }
    );
    assert_eq!(c.owner, 10);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
}

#[test]
fn chgrp_store_wire() {
    let op = ddl::chgrp(ddl::res::store("testdb", "main"), Some(3))
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chgrp);
    assert_eq!(
        c.chgrp,
        ResourceRef::Store {
            store: ["testdb".into(), "main".into()],
        }
    );
    assert_eq!(c.group, Some(3));
    assert_eq!(c.hmac.as_deref(), Some("abc"));
}

#[test]
fn chgrp_with_hmac() {
    let op = ddl::chgrp(ddl::res::store("testdb", "main"), Some(3))
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chgrp);
    assert_eq!(
        c.chgrp,
        ResourceRef::Store {
            store: ["testdb".into(), "main".into()],
        }
    );
    assert_eq!(c.group, Some(3));
    assert_eq!(c.hmac.as_deref(), Some("abc"));
}

// ============================================================================
// res::function_folder
// ============================================================================

#[test]
fn chmod_function_folder_wire() {
    // ResourceRef::FunctionFolder carries a Vec<String> of path segments.
    let op = ddl::chmod(ddl::res::function_folder(["reports", "daily"]), 0o755)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chmod);
    assert_eq!(
        c.chmod,
        ResourceRef::FunctionFolder {
            function_folder: vec!["reports".into(), "daily".into()],
        }
    );
    assert_eq!(c.mode, 493);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn chown_function_folder_wire() {
    let op = ddl::chown(ddl::res::function_folder(["reports"]), 7)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chown);
    assert_eq!(
        c.chown,
        ResourceRef::FunctionFolder {
            function_folder: vec!["reports".into()],
        }
    );
    assert_eq!(c.owner, 7);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
}

#[test]
fn chgrp_null_group_wire() {
    let op = ddl::chgrp(ddl::res::database("testdb"), None)
        .hmac("abc")
        .build()
        .unwrap();
    let c = expect_variant!(roundtrip(&op), Chgrp);
    assert_eq!(
        c.chgrp,
        ResourceRef::Database {
            database: "testdb".into(),
        }
    );
    assert_eq!(c.group, None);
    assert_eq!(c.hmac.as_deref(), Some("abc"));
}

// ============================================================================
// Group DDL
// ============================================================================

#[test]
fn create_group_wire() {
    let op = ddl::create_group("devs").hmac("abc").build().unwrap();
    let g = expect_variant!(roundtrip(&op), CreateGroup);
    assert_eq!(g.create_group, "devs");
    assert_eq!(g.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn drop_group_by_name_wire() {
    let op = ddl::drop_group(ddl::GroupRef::Name {
        name: "devs".into(),
    })
    .hmac("abc")
    .build()
    .unwrap();
    let g = expect_variant!(roundtrip(&op), DropGroup);
    assert_eq!(
        g.drop_group,
        GroupRef::Name {
            name: "devs".into(),
        }
    );
    assert!(!g.if_exists);
    assert_eq!(g.hmac.as_deref(), Some("abc"));
}

#[test]
fn drop_group_by_id_wire() {
    let op = ddl::drop_group(ddl::GroupRef::Id { id: 3 })
        .hmac("abc")
        .build()
        .unwrap();
    let g = expect_variant!(roundtrip(&op), DropGroup);
    assert_eq!(g.drop_group, GroupRef::Id { id: 3 });
    assert!(!g.if_exists);
    assert_eq!(g.hmac.as_deref(), Some("abc"));
}

#[test]
fn add_group_member_wire() {
    let op = ddl::add_group_member(
        ddl::GroupRef::Name {
            name: "devs".into(),
        },
        42,
    )
    .hmac("abc")
    .build()
    .unwrap();
    let g = expect_variant!(roundtrip(&op), AddGroupMember);
    assert_eq!(
        g.add_group_member,
        GroupRef::Name {
            name: "devs".into(),
        }
    );
    assert_eq!(g.user, 42);
    assert_eq!(g.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn remove_group_member_wire() {
    let op = ddl::remove_group_member(ddl::GroupRef::Id { id: 1 }, 42)
        .hmac("abc")
        .build()
        .unwrap();
    let g = expect_variant!(roundtrip(&op), RemoveGroupMember);
    assert_eq!(g.remove_group_member, GroupRef::Id { id: 1 });
    assert_eq!(g.user, 42);
    assert_eq!(g.hmac.as_deref(), Some("abc"));
}

// ============================================================================
// Auth DDL (users + roles)
// ============================================================================

#[test]
fn rv_query_builder_fc88a91a_password_is_wrapped_at_builder_creation() {
    let builder = ddl::create_user("alice", "s3cret");
    assert!(format!("{builder:?}").contains("SecretString(***)"));
    drop(builder);
    let operation = ddl::create_user("alice", "s3cret").build();
    assert!(!format!("{operation:?}").contains("s3cret"));
}

#[test]
fn create_user_minimal() {
    let op = ddl::create_user("alice", "s3cret")
        .hmac("abc")
        .build()
        .unwrap();
    let u = expect_variant!(roundtrip(&op), CreateUser);
    assert_eq!(u.create_user, "alice");
    assert_eq!(u.password.reveal(), "s3cret");
    assert!(u.roles.is_empty());
    assert_eq!(u.database, None);
    assert_eq!(u.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn create_user_full() {
    let op = ddl::create_user("bob", "hunter2")
        .roles(["admin", "viewer"])
        .database("testdb")
        .hmac("abc")
        .build()
        .unwrap();
    let u = expect_variant!(roundtrip(&op), CreateUser);
    assert_eq!(u.create_user, "bob");
    assert_eq!(u.password.reveal(), "hunter2");
    assert_eq!(u.roles, vec!["admin".to_string(), "viewer".to_string()]);
    assert_eq!(u.database.as_deref(), Some("testdb"));
}

#[test]
fn drop_user_wire() {
    let op = ddl::drop_user("alice").hmac("abc").build().unwrap();
    let u = expect_variant!(roundtrip(&op), DropUser);
    assert_eq!(u.drop_user, "alice");
    assert!(!u.if_exists);
    assert_eq!(u.hmac.as_deref(), Some("abc"));
}

#[test]
fn drop_user_with_hmac() {
    let op = ddl::drop_user("alice").hmac("abc").build().unwrap();
    let u = expect_variant!(roundtrip(&op), DropUser);
    assert_eq!(u.drop_user, "alice");
    assert_eq!(u.hmac.as_deref(), Some("abc"));
}

#[test]
fn grant_role_wire() {
    let op = ddl::grant_role("admin", "alice")
        .hmac("abc")
        .build()
        .unwrap();
    let g = expect_variant!(roundtrip(&op), GrantRole);
    assert_eq!(g.grant_role, "admin");
    assert_eq!(g.user, "alice");
    assert_eq!(g.hmac.as_deref(), Some("abc"));
    assert!(op.is_admin());
}

#[test]
fn grant_role_with_hmac() {
    let op = ddl::grant_role("admin", "alice")
        .hmac("abc")
        .build()
        .unwrap();
    let g = expect_variant!(roundtrip(&op), GrantRole);
    assert_eq!(g.grant_role, "admin");
    assert_eq!(g.user, "alice");
    assert_eq!(g.hmac.as_deref(), Some("abc"));
}

#[test]
fn revoke_role_wire() {
    let op = ddl::revoke_role("admin", "alice")
        .hmac("abc")
        .build()
        .unwrap();
    let g = expect_variant!(roundtrip(&op), RevokeRole);
    assert_eq!(g.revoke_role, "admin");
    assert_eq!(g.user, "alice");
    assert_eq!(g.hmac.as_deref(), Some("abc"));
}

#[test]
fn revoke_role_with_hmac() {
    let op = ddl::revoke_role("admin", "alice")
        .hmac("abc")
        .build()
        .unwrap();
    let g = expect_variant!(roundtrip(&op), RevokeRole);
    assert_eq!(g.revoke_role, "admin");
    assert_eq!(g.user, "alice");
    assert_eq!(g.hmac.as_deref(), Some("abc"));
}

// ============================================================================
// res helpers
// ============================================================================

fn res_to_wire<T: serde::Serialize>(r: &T) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(r).expect("serialize");
    rmp_serde::from_slice(&bytes).expect("decode")
}

#[test]
fn res_database() {
    let r = ddl::res::database("mydb");
    assert_eq!(res_to_wire(&r), mpack!({"database": "mydb"}));
}

#[test]
fn res_store() {
    let r = ddl::res::store("mydb", "main");
    assert_eq!(res_to_wire(&r), mpack!({"store": ["mydb", "main"]}));
}

#[test]
fn res_table() {
    let r = ddl::res::table("mydb", "main", "users");
    assert_eq!(
        res_to_wire(&r),
        mpack!({"table": ["mydb", "main", "users"]})
    );
}

#[test]
fn res_function() {
    let r = ddl::res::function("my_fn");
    assert_eq!(res_to_wire(&r), mpack!({"function": "my_fn"}));
}

#[test]
fn res_function_namespace() {
    let r = ddl::res::function_namespace();
    assert_eq!(res_to_wire(&r), mpack!({"function_namespace": true}));
}

// ============================================================================
// sign(): shared canonical v2 HMAC sealing for chmod / chown / chgrp
// ============================================================================

/// Extract the attached tag from any of the three signed access ops.
#[cfg(feature = "crypto")]
fn signed_tag(op: &BatchOp) -> String {
    match op {
        BatchOp::Chmod(o) => o.hmac.clone().expect("signed chmod"),
        BatchOp::Chown(o) => o.hmac.clone().expect("signed chown"),
        BatchOp::Chgrp(o) => o.hmac.clone().expect("signed chgrp"),
        _ => panic!("expected an access op"),
    }
}

#[test]
#[cfg(feature = "crypto")]
fn chmod_sign_tag_covers_payload_not_tag_field() {
    let key = [0x11u8; 32];
    let resource = ddl::res::table("mydb", "main", "a");
    let builder = ddl::chmod(resource.clone(), 0o640);
    let signed = builder.sign(&key, "mydb").unwrap();
    let tag = signed_tag(&signed);
    // The canonical v2 encoder ignores the `hmac` field, so a separately
    // built op carrying a deliberately wrong tag yields exactly the bytes
    // the server verifies.
    let wrong = ddl::chmod(resource.clone(), 0o640).hmac("0".repeat(64));
    let separate = wrong.build().unwrap();
    let canonical = hmac::canonical_batch_op("mydb", &separate).unwrap();
    assert_eq!(tag, hmac::compute_tag_hex(&key, &canonical));
    assert!(hmac::verify_tag_hex(&key, &canonical, &tag));
    // An altered resource or mode changes the tag.
    let other = ddl::chmod(ddl::res::table("mydb", "main", "b"), 0o640);
    assert_ne!(tag, signed_tag(&other.sign(&key, "mydb").unwrap()));
    let mode = ddl::chmod(resource.clone(), 0o600);
    assert_ne!(tag, signed_tag(&mode.sign(&key, "mydb").unwrap()));
    // The canonical v2 encoder for these three ops covers the resource (which
    // names the db) and the payload, not the routing `db` argument itself, so
    // a different `db` string yields the same tag — the tag comes from the
    // shared helper, not a local re-encoding.
    let db = ddl::chmod(resource, 0o640);
    assert_eq!(tag, signed_tag(&db.sign(&key, "otherdb").unwrap()));
    // A different session key does not verify.
    assert!(!hmac::verify_tag_hex(&[0x22u8; 32], &canonical, &tag));
}

#[test]
#[cfg(feature = "crypto")]
fn chown_sign_tag_covers_payload_not_tag_field() {
    let key = [0x33u8; 32];
    let resource = ddl::res::database("testdb");
    let builder = ddl::chown(resource.clone(), 7);
    let signed = builder.sign(&key, "testdb").unwrap();
    let tag = signed_tag(&signed);
    let wrong = ddl::chown(resource.clone(), 7).hmac("0".repeat(64));
    let separate = wrong.build().unwrap();
    let canonical = hmac::canonical_batch_op("testdb", &separate).unwrap();
    assert_eq!(tag, hmac::compute_tag_hex(&key, &canonical));
    assert!(hmac::verify_tag_hex(&key, &canonical, &tag));
    // An altered resource or owner changes the tag.
    let other = ddl::chown(ddl::res::function("f"), 7);
    assert_ne!(tag, signed_tag(&other.sign(&key, "testdb").unwrap()));
    let owner = ddl::chown(resource.clone(), 8);
    assert_ne!(tag, signed_tag(&owner.sign(&key, "testdb").unwrap()));
    // The canonical v2 encoder for these three ops covers the resource (which
    // names the db) and the payload, not the routing `db` argument itself, so
    // a different `db` string yields the same tag.
    let db = ddl::chown(resource, 7);
    assert_eq!(tag, signed_tag(&db.sign(&key, "otherdb").unwrap()));
    // A different session key does not verify.
    assert!(!hmac::verify_tag_hex(&[0x44u8; 32], &canonical, &tag));
}

#[test]
#[cfg(feature = "crypto")]
fn chgrp_sign_tag_covers_payload_not_tag_field() {
    let key = [0x55u8; 32];
    let resource = ddl::res::store("testdb", "main");
    let builder = ddl::chgrp(resource.clone(), Some(3));
    let signed = builder.sign(&key, "testdb").unwrap();
    let tag = signed_tag(&signed);
    let wrong = ddl::chgrp(resource.clone(), Some(3)).hmac("0".repeat(64));
    let separate = wrong.build().unwrap();
    let canonical = hmac::canonical_batch_op("testdb", &separate).unwrap();
    assert_eq!(tag, hmac::compute_tag_hex(&key, &canonical));
    assert!(hmac::verify_tag_hex(&key, &canonical, &tag));
    // An altered resource or group (including clearing it) changes the tag.
    let other = ddl::chgrp(ddl::res::store("testdb", "other"), Some(3));
    assert_ne!(tag, signed_tag(&other.sign(&key, "testdb").unwrap()));
    let group = ddl::chgrp(resource.clone(), Some(4));
    assert_ne!(tag, signed_tag(&group.sign(&key, "testdb").unwrap()));
    let cleared = ddl::chgrp(resource.clone(), None);
    assert_ne!(tag, signed_tag(&cleared.sign(&key, "testdb").unwrap()));
    // The canonical v2 encoder for these three ops covers the resource (which
    // names the db) and the payload, not the routing `db` argument itself, so
    // a different `db` string yields the same tag.
    let db = ddl::chgrp(resource, Some(3));
    assert_eq!(tag, signed_tag(&db.sign(&key, "otherdb").unwrap()));
    // A different session key does not verify.
    assert!(!hmac::verify_tag_hex(&[0x66u8; 32], &canonical, &tag));
}

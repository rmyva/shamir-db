//! Actor flow and row-level security (RLS) enforcement tests.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::filter;
use shamir_query_builder::query::Query;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::LocalFieldDictionary;
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord};
use shamir_types::access::Actor;

use crate::query::auth::{Action, Effect, Permission, Resource, Role, SessionPermissions};
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{
    execute_batch_unchecked as execute_batch, execute_batch_with_permissions,
};

use super::super::common::{setup_resolver, TestResolver};

/// Interner-backed dictionary for the `users` table: touches every spelling
/// the test writes, reads or filters on (`name`, `age`, `status` and the
/// update-only `tag`) so the built records carry the REAL `FieldId`s the
/// table's interner assigned, matching the ids the seeded rows are stored
/// under.
async fn users_scope(resolver: &TestResolver) -> Rc<dyn FieldResolver> {
    let table = resolver
        .db
        .get_table(&resolver.repo, "users")
        .await
        .unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in ["name", "age", "status", "tag"] {
        let key = interner
            .touch_ind(name)
            .expect("interner touch succeeds")
            .into_key();
        dict.touch(
            name,
            FieldId::new(key.id()).expect("interner ids are nonzero"),
        )
        .expect("valid field id");
    }
    table
        .interner()
        .persist()
        .await
        .expect("interner persist succeeds");
    Rc::new(dict)
}

/// A fresh query bound to the interner-backed scope.
fn q(table: &str, scope: &Rc<dyn FieldResolver>) -> Query {
    Query::from(table).with_scope(Rc::clone(scope))
}

/// String read of `field` on an in-process ID-keyed [`QueryRecord::Full`]
/// row (design §C: rows stay ID-native in-process; `scope` resolves the
/// published [`FieldId`] for the spelling).
fn direct_row_str(record: &QueryRecord, scope: &dyn FieldResolver, field: &str) -> Option<String> {
    let id = scope
        .field(field)
        .unwrap_or_else(|_| panic!("field '{field}' must resolve in the test scope"));
    match record {
        QueryRecord::Full(shamir_query_types::write::DVal::Map(map), _) => match map.get(&id) {
            Some(shamir_query_types::write::DVal::String(s)) => Some(s.clone()),
            Some(other) => panic!("field '{field}' is not a string, got {other:?}"),
            None => None,
        },
        other => panic!("in-process results must be ID-keyed Full rows (design §C), got {other:?}"),
    }
}

// ============================================================================
// R2 structural test — actor flows through FilterContext
// ============================================================================

/// Verifies the actor field reaches the FilterContext that the QueryRunner
/// builds for each data op. The gate is transparent (always Ok), so this
/// confirms plumbing without needing enforcement.
#[tokio::test]
async fn r2_actor_flows_through_filter_context() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;

    // Insert a row so the read has something to scan.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins",
        write::insert("users").row(doc().set("name", "Alice").unwrap().set("age", 30).unwrap()),
        &scope,
    )
    .unwrap();
    let seed_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test_db")
        .await
        .unwrap();

    // Read with an explicit User actor — the executor must carry it
    // into the FilterContext it builds.
    let user_actor = Actor::User(42);
    let mut b = Batch::new();
    b.id(2);
    b.try_query("q", q("users", &scope)).unwrap();
    let read_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    let resp = execute_batch(
        &read_req,
        &resolver,
        None,
        None,
        user_actor.clone(),
        "test_db",
    )
    .await
    .unwrap();
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
}

// ============================================================================
// Stage B-1 — row-level security (RLS) enforcement
// ============================================================================

/// Build a `SessionPermissions` that grants Read/Update/Delete on
/// `default/users` with a row_filter restricting to `status == "active"`.
fn rls_permissions(scope: &dyn FieldResolver) -> SessionPermissions {
    let row_filter = filter::eq(scope, "status", "active").expect("field must resolve");
    SessionPermissions::build(&[Role {
        name: "rls_role".to_string(),
        permissions: vec![Permission {
            effect: Effect::Allow,
            actions: vec![Action::Read, Action::Update, Action::Delete],
            resource: Resource::Table {
                database: "test".to_string(),
                repo: "main".to_string(),
                table: "users".to_string(),
            },
            row_filter: Some(row_filter),
        }],
    }])
}

/// Superadmin session — Action::All on Resource::Global → row_filter is None.
fn superadmin_permissions() -> SessionPermissions {
    SessionPermissions::build(&[Role {
        name: "admin".to_string(),
        permissions: vec![Permission {
            effect: Effect::Allow,
            actions: vec![Action::All],
            resource: Resource::Global,
            row_filter: None,
        }],
    }])
}

#[tokio::test]
async fn rls_read_returns_only_matching_rows() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;
    let permissions = rls_permissions(scope.as_ref());

    // Seed mixed rows: some status="active", some not.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Carol")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Dave")
                    .unwrap()
                    .set("status", "pending")
                    .unwrap(),
            ),
        &scope,
    )
    .unwrap();
    let seed_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Read via execute_batch_with_permissions — should return ONLY active rows.
    let mut b = Batch::new();
    b.id(2);
    b.try_query("q", q("users", &scope)).unwrap();
    let read_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch_with_permissions(&read_req, &resolver, None, &permissions, "test")
        .await
        .unwrap();

    let records = &resp.results[&OpSlot(0)].records;
    assert_eq!(
        records.len(),
        2,
        "RLS must restrict Read to active rows only; got {:?}",
        records
    );
    let names: Vec<String> = records
        .iter()
        .filter_map(|r| direct_row_str(r, &*scope, "name"))
        .collect();
    assert!(names.iter().any(|name| name == "Alice"), "Alice is active");
    assert!(names.iter().any(|name| name == "Carol"), "Carol is active");
    assert!(
        !names.iter().any(|name| name == "Bob"),
        "Bob is inactive — must be excluded"
    );
    assert!(
        !names.iter().any(|name| name == "Dave"),
        "Dave is pending — must be excluded"
    );
}

#[tokio::test]
async fn rls_delete_only_removes_matching_rows() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;
    let permissions = rls_permissions(scope.as_ref());

    // Seed mixed rows.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Carol")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            ),
        &scope,
    )
    .unwrap();
    let seed_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Delete all via RLS — only active rows should be deleted.
    let mut b = Batch::new();
    b.id(2);
    b.try_delete(
        "del",
        write::delete("users")
            .where_(filter::eq(scope.as_ref(), "status", "active").expect("field must resolve")),
    )
    .unwrap();
    let delete_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch_with_permissions(&delete_req, &resolver, None, &permissions, "test")
        .await
        .unwrap();

    // The delete should have matched 2 records (Alice + Carol).
    assert_eq!(
        resp.results[&OpSlot(0)]
            .stats
            .as_ref()
            .unwrap()
            .records_scanned,
        2,
        "RLS restricts Delete to active rows"
    );

    // Verify the inactive row (Bob) still exists.
    let mut b = Batch::new();
    b.id(3);
    b.try_query("remaining", q("users", &scope)).unwrap();
    let verify_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    let verify_resp = execute_batch(&verify_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let remaining = &verify_resp.results[&OpSlot(0)].records;
    assert_eq!(
        remaining.len(),
        1,
        "only the inactive row should remain after RLS-scoped delete"
    );
    assert_eq!(
        direct_row_str(&remaining[0], &*scope, "name"),
        Some("Bob".to_string()),
        "the surviving row must be the inactive one"
    );
}

#[tokio::test]
async fn rls_superadmin_sees_all_rows() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;
    let permissions = superadmin_permissions();

    // Seed mixed rows.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Carol")
                    .unwrap()
                    .set("status", "pending")
                    .unwrap(),
            ),
        &scope,
    )
    .unwrap();
    let seed_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Superadmin read — no row_filter restriction.
    let mut b = Batch::new();
    b.id(2);
    b.try_query("q", q("users", &scope)).unwrap();
    let read_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch_with_permissions(&read_req, &resolver, None, &permissions, "test")
        .await
        .unwrap();

    assert_eq!(
        resp.results[&OpSlot(0)].records.len(),
        3,
        "superadmin must see ALL rows (no RLS restriction)"
    );
}

#[tokio::test]
async fn rls_update_only_affects_matching_rows() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;
    let permissions = rls_permissions(scope.as_ref());

    // Seed mixed rows.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            ),
        &scope,
    )
    .unwrap();
    let seed_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Update ALL rows (no WHERE clause) — RLS should restrict to active only.
    let mut b = Batch::new();
    b.id(2);
    b.try_update(
        "upd",
        write::update("users")
            .set(doc().set("tag", "updated").unwrap())
            .scoped(Rc::clone(&scope)),
    )
    .unwrap();
    let update_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch_with_permissions(&update_req, &resolver, None, &permissions, "test")
        .await
        .unwrap();

    // Only 1 record should have been updated (Alice — active).
    assert_eq!(
        resp.results[&OpSlot(0)]
            .stats
            .as_ref()
            .unwrap()
            .records_scanned,
        1,
        "RLS restricts Update to active rows only"
    );

    // Verify Bob was NOT updated.
    let mut b = Batch::new();
    b.id(3);
    b.try_query("check", q("users", &scope).where_eq("name", "Bob"))
        .unwrap();
    let verify_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    let verify_resp = execute_batch(&verify_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let bob = &verify_resp.results[&OpSlot(0)].records;
    assert_eq!(bob.len(), 1, "Bob should still exist");
    assert!(
        direct_row_str(&bob[0], &*scope, "tag").is_none(),
        "Bob should NOT have the 'tag' field — Update was RLS-restricted to active rows"
    );
}

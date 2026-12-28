use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::admin::FkAction;
use shamir_query_types::read::OpSlot;
use shamir_types::access::Actor;

use super::support::FkTestResolver;
use super::support::{bind_fk_validator, count_rows, insert_helper, make_scope, read_first_field};
use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::TableConfig;
use crate::validator::ValidatorRegistry;

/// Stamp the batch with the fixture's wire scope and build it.
fn scoped(
    mut b: shamir_query_builder::batch::Batch,
    wire_scope: &shamir_query_types::read::ScopeTable,
) -> shamir_query_types::batch::BatchRequest {
    b.scopes([wire_scope.clone()]);
    b.build()
}

// ═══════════════════════════════════════════════════════════════════════════════
// CASCADE: delete parent → child also deleted
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cascade_deletes_child_when_parent_deleted() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    bind_fk_validator(
        &db,
        &registry,
        "child",
        "child_fk_cascade",
        "parent_id",
        "parent",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, _) = make_scope(
        &resolver,
        "parent",
        &["id", "name", "cid", "parent_id", "label"],
    )
    .await;

    // Insert parent + child.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_parent",
        write::insert("parent").row(doc().set("id", 1).unwrap().set("name", "Alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    b.try_insert(
        "ins_child",
        write::insert("child").row(
            doc()
                .set("cid", 10)
                .unwrap()
                .set("parent_id", 1)
                .unwrap()
                .set("label", "c1")
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert_eq!(count_rows(&resolver, "child").await, 1);

    // Delete parent → child should also be deleted (Cascade).
    let mut b = Batch::new();
    b.id(3);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(resp.results.contains_key(&OpSlot(0)));

    // Parent gone.
    assert_eq!(count_rows(&resolver, "parent").await, 0);
    // Child also gone (cascade).
    assert_eq!(count_rows(&resolver, "child").await, 0);
}

// ═══════════════════════════════════════════════════════════════════════════════
// CASCADE chain: A→B→C, deleting A removes B and C
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cascade_chain_a_to_b_to_c() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![
            TableConfig::new("a"),
            TableConfig::new("b"),
            TableConfig::new("c"),
        ],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    // B has FK→A (Cascade), C has FK→B (Cascade).
    bind_fk_validator(
        &db,
        &registry,
        "b",
        "b_fk_a",
        "a_id",
        "a",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;
    bind_fk_validator(
        &db,
        &registry,
        "c",
        "c_fk_b",
        "b_id",
        "b",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, _) = make_scope(&resolver, "a", &["id", "a_id", "b_id"]).await;

    // Insert A, B, C.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ia",
        write::insert("a").row(doc().set("id", 1).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    b.try_insert(
        "ib",
        write::insert("b").row(doc().set("id", 2).unwrap().set("a_id", 1).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(3);
    b.try_insert(
        "ic",
        write::insert("c").row(doc().set("id", 3).unwrap().set("b_id", 2).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert_eq!(count_rows(&resolver, "a").await, 1);
    assert_eq!(count_rows(&resolver, "b").await, 1);
    assert_eq!(count_rows(&resolver, "c").await, 1);

    // Delete A → B and C should also be cascade-deleted.
    let mut b = Batch::new();
    b.id(4);
    b.try_delete(
        "da",
        write::delete("a").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(resp.results.contains_key(&OpSlot(0)));

    assert_eq!(count_rows(&resolver, "a").await, 0);
    assert_eq!(count_rows(&resolver, "b").await, 0);
    assert_eq!(count_rows(&resolver, "c").await, 0);
}

// ═══════════════════════════════════════════════════════════════════════════════
// CASCADE cycle: A→B→A, depth-guard error, no partial corruption
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cascade_cycle_triggers_depth_guard() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("x"), TableConfig::new("y")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    // X has FK→Y (Cascade), Y has FK→X (Cascade) — a cycle.
    bind_fk_validator(
        &db,
        &registry,
        "x",
        "x_fk_y",
        "y_id",
        "y",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;
    bind_fk_validator(
        &db,
        &registry,
        "y",
        "y_fk_x",
        "x_id",
        "x",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, _) = make_scope(&resolver, "x", &["id", "x_id", "y_id"]).await;

    // Insert X(id=1, y_id=2), Y(id=2, x_id=1).
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ix",
        write::insert("x").row(doc().set("id", 1).unwrap().set("y_id", 2).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    b.try_insert(
        "iy",
        write::insert("y").row(doc().set("id", 2).unwrap().set("x_id", 1).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Delete X → cascade should recurse X→Y→X→Y... and hit depth guard.
    let mut b = Batch::new();
    b.id(3);
    b.try_delete(
        "dx",
        write::delete("x").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test").await;

    // The batch should fail with fk_cascade_depth.
    match resp {
        Err(e) => {
            assert!(
                e.code() == Some("fk_cascade_depth"),
                "expected fk_cascade_depth error, got: {e:?}"
            );
        }
        Ok(r) => {
            // Check the per-alias error.
            let _ = r;
            panic!("Expected fk_cascade_depth error on cycle");
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// CASCADE diamond: A←B←D and A←C←D (D reachable via two distinct paths)
//
// This is a legal acyclic DAG (diamond), NOT a cycle.  Before the per-path
// cycle-guard fix, the global `visited` set kept "D" after the B-branch
// returned, so the C-branch's attempt to cascade through D tripped a false
// `fk_cascade_depth` error — aborting a perfectly legal DELETE.
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cascade_diamond_topology_succeeds() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![
            TableConfig::new("a"),
            TableConfig::new("b"),
            TableConfig::new("c"),
            TableConfig::new("d"),
        ],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    // B.a_id CASCADE→A, C.a_id CASCADE→A (two independent branches).
    bind_fk_validator(
        &db,
        &registry,
        "b",
        "b_fk_a",
        "a_id",
        "a",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;
    bind_fk_validator(
        &db,
        &registry,
        "c",
        "c_fk_a",
        "a_id",
        "a",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;
    // D.b_id CASCADE→B, D.c_id CASCADE→C — D is reachable from A via BOTH
    // branches, forming a diamond: A ← B ← D and A ← C ← D.
    bind_fk_validator(
        &db,
        &registry,
        "d",
        "d_fk_b",
        "b_id",
        "b",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;
    bind_fk_validator(
        &db,
        &registry,
        "d",
        "d_fk_c",
        "c_id",
        "c",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, _) = make_scope(&resolver, "a", &["id", "a_id", "b_id", "c_id"]).await;

    // Insert A(id=1), B(id=2, a_id=1), C(id=3, a_id=1), D(id=4, b_id=2, c_id=3).
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ia",
        write::insert("a").row(doc().set("id", 1).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    b.try_insert(
        "ib",
        write::insert("b").row(doc().set("id", 2).unwrap().set("a_id", 1).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(3);
    b.try_insert(
        "ic",
        write::insert("c").row(doc().set("id", 3).unwrap().set("a_id", 1).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(4);
    b.try_insert(
        "id_row",
        write::insert("d").row(
            doc()
                .set("id", 4)
                .unwrap()
                .set("b_id", 2)
                .unwrap()
                .set("c_id", 3)
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert_eq!(count_rows(&resolver, "a").await, 1);
    assert_eq!(count_rows(&resolver, "b").await, 1);
    assert_eq!(count_rows(&resolver, "c").await, 1);
    assert_eq!(count_rows(&resolver, "d").await, 1);

    // Delete A → cascade through B and C, both reaching D.
    // This must SUCCEED (not error with fk_cascade_depth), and D must be
    // deleted exactly once (no double-delete error mid-cascade).
    let mut b = Batch::new();
    b.id(5);
    b.try_delete(
        "da",
        write::delete("a").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(resp.results.contains_key(&OpSlot(0)));

    // All four tables should be empty — the whole diamond was cascade-deleted.
    assert_eq!(count_rows(&resolver, "a").await, 0);
    assert_eq!(count_rows(&resolver, "b").await, 0);
    assert_eq!(count_rows(&resolver, "c").await, 0);
    assert_eq!(count_rows(&resolver, "d").await, 0);
}

// ═══════════════════════════════════════════════════════════════════════════════
// SET NULL: delete parent → child survives with FK field == Null
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn set_null_nulls_child_field_when_parent_deleted() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    bind_fk_validator(
        &db,
        &registry,
        "child",
        "child_fk_setnull",
        "parent_id",
        "parent",
        "id",
        FkAction::SetNull,
        true, // nullable
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, _) = make_scope(
        &resolver,
        "parent",
        &["id", "name", "cid", "parent_id", "label"],
    )
    .await;

    // Insert parent + child.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_parent",
        write::insert("parent").row(doc().set("id", 1).unwrap().set("name", "Alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    b.try_insert(
        "ins_child",
        write::insert("child").row(
            doc()
                .set("cid", 10)
                .unwrap()
                .set("parent_id", 1)
                .unwrap()
                .set("label", "c1")
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert_eq!(count_rows(&resolver, "child").await, 1);

    // Delete parent → child should survive with parent_id == Null.
    let mut b = Batch::new();
    b.id(3);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(resp.results.contains_key(&OpSlot(0)));

    // Parent gone.
    assert_eq!(count_rows(&resolver, "parent").await, 0);
    // Child survives.
    assert_eq!(count_rows(&resolver, "child").await, 1);
    // parent_id is now Null.
    let val = read_first_field(&resolver, "child", "parent_id").await;
    assert_eq!(val, Some(shamir_types::types::value::QueryValue::Null));
}

// ═══════════════════════════════════════════════════════════════════════════════
// SET NULL on non-nullable field → error
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn set_null_on_non_nullable_field_errors() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    bind_fk_validator(
        &db,
        &registry,
        "child",
        "child_fk_setnull_nn",
        "parent_id",
        "parent",
        "id",
        FkAction::SetNull,
        false, // NOT nullable
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, _) = make_scope(
        &resolver,
        "parent",
        &["id", "name", "cid", "parent_id", "label"],
    )
    .await;

    // Insert parent + child.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_parent",
        write::insert("parent").row(doc().set("id", 1).unwrap().set("name", "Alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    b.try_insert(
        "ins_child",
        write::insert("child").row(
            doc()
                .set("cid", 10)
                .unwrap()
                .set("parent_id", 1)
                .unwrap()
                .set("label", "c1")
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Delete parent → should fail with set_null_requires_nullable.
    let mut b = Batch::new();
    b.id(3);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test").await;

    match resp {
        Err(e) => {
            assert!(
                e.code() == Some("set_null_requires_nullable"),
                "expected set_null_requires_nullable error, got: {e:?}"
            );
        }
        Ok(_) => panic!("Expected set_null_requires_nullable error"),
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Fix 1 (Finding 11) — Int↔F64 coercion in cascade/setnull child matching.
//
// `scalar_ref_matches_qv` previously did exact same-variant matching only, so a
// parent key stored as `Int(5)` failed to match a child FK stored as `F64(5.0)`
// (and vice-versa) — the child was invisible to cascade scans and silently
// survived a parent delete with a dangling reference.  Both copies (this file +
// `fk_on_update.rs`) now delegate to `scalar_ref_cmp_qv`, which bridges the
// Int/F64 divide consistently with every other comparison layer.
// ═══════════════════════════════════════════════════════════════════════════════

/// CASCADE: parent key `Int(1)`, child FK field `F64(1.0)` — the cascade scan
/// must bridge the type divide and actually delete the child row.
#[tokio::test]
async fn cascade_int_parent_f64_child_coercion() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    bind_fk_validator(
        &db,
        &registry,
        "child",
        "child_fk_cascade_coerce_int_f64",
        "parent_id",
        "parent",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;

    let (scope, _) = make_scope(
        &resolver,
        "parent",
        &["id", "name", "cid", "parent_id", "label"],
    )
    .await;

    // Parent key stored as Int(1).
    insert_helper(
        &resolver,
        "parent",
        scope.as_ref(),
        doc().set("id", 1_i64).unwrap().set("name", "P").unwrap(),
    )
    .await;
    // Child FK field stored as F64(1.0) — cross-type reference.
    insert_helper(
        &resolver,
        "child",
        scope.as_ref(),
        doc()
            .set("cid", 10_i64)
            .unwrap()
            .set("parent_id", 1.0_f64)
            .unwrap()
            .set("label", "c")
            .unwrap(),
    )
    .await;

    assert_eq!(count_rows(&resolver, "child").await, 1);

    // Delete parent (Int(1)) → child (F64(1.0)) must cascade-delete.
    let mut b = Batch::new();
    b.id(3);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(resp.results.contains_key(&OpSlot(0)));

    assert_eq!(count_rows(&resolver, "parent").await, 0);
    assert_eq!(
        count_rows(&resolver, "child").await,
        0,
        "F64-typed child FK must cascade-delete with Int-typed parent key"
    );
}

/// CASCADE: reverse direction — parent key `F64(1.0)`, child FK field `Int(1)`.
#[tokio::test]
async fn cascade_f64_parent_int_child_coercion() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    bind_fk_validator(
        &db,
        &registry,
        "child",
        "child_fk_cascade_coerce_f64_int",
        "parent_id",
        "parent",
        "id",
        FkAction::Cascade,
        true,
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;

    let (scope, _) = make_scope(
        &resolver,
        "parent",
        &["id", "name", "cid", "parent_id", "label"],
    )
    .await;

    // Parent key stored as F64(1.0).
    insert_helper(
        &resolver,
        "parent",
        scope.as_ref(),
        doc().set("id", 1.0_f64).unwrap().set("name", "P").unwrap(),
    )
    .await;
    // Child FK field stored as Int(1).
    insert_helper(
        &resolver,
        "child",
        scope.as_ref(),
        doc()
            .set("cid", 10_i64)
            .unwrap()
            .set("parent_id", 1_i64)
            .unwrap()
            .set("label", "c")
            .unwrap(),
    )
    .await;

    assert_eq!(count_rows(&resolver, "child").await, 1);

    // Delete parent (F64(1.0)) → child (Int(1)) must cascade-delete.
    let mut b = Batch::new();
    b.id(3);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1.0_f64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(resp.results.contains_key(&OpSlot(0)));

    assert_eq!(count_rows(&resolver, "parent").await, 0);
    assert_eq!(
        count_rows(&resolver, "child").await,
        0,
        "Int-typed child FK must cascade-delete with F64-typed parent key"
    );
}

/// SET NULL: parent key `Int(1)`, child FK field `F64(1.0)` — the SetNull scan
/// must coerce and null the child field (not silently leave a dangling ref).
#[tokio::test]
async fn set_null_int_parent_f64_child_coercion() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());

    bind_fk_validator(
        &db,
        &registry,
        "child",
        "child_fk_setnull_coerce",
        "parent_id",
        "parent",
        "id",
        FkAction::SetNull,
        true, // nullable
    )
    .await;

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let wire_scope = default_repo_scope(&resolver.db).await;

    let (scope, _) = make_scope(
        &resolver,
        "parent",
        &["id", "name", "cid", "parent_id", "label"],
    )
    .await;

    insert_helper(
        &resolver,
        "parent",
        scope.as_ref(),
        doc().set("id", 1_i64).unwrap().set("name", "P").unwrap(),
    )
    .await;
    insert_helper(
        &resolver,
        "child",
        scope.as_ref(),
        doc()
            .set("cid", 10_i64)
            .unwrap()
            .set("parent_id", 1.0_f64)
            .unwrap()
            .set("label", "c")
            .unwrap(),
    )
    .await;

    // Delete parent → child survives with parent_id == Null (coercion applied).
    let mut b = Batch::new();
    b.id(3);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let req = scoped(b, &wire_scope);
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(resp.results.contains_key(&OpSlot(0)));

    assert_eq!(count_rows(&resolver, "parent").await, 0);
    assert_eq!(count_rows(&resolver, "child").await, 1);
    let val = read_first_field(&resolver, "child", "parent_id").await;
    assert_eq!(
        val,
        Some(shamir_types::types::value::QueryValue::Null),
        "F64-typed child FK must be nulled via coercion"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// Fix 2 Site C — self-referential ON DELETE SET NULL.
//
// Self-referential SET NULL is single-level (never recurses), so it is safe to
// enable.  Deleting a manager with direct subordinates nulls their manager_id;
// a subordinate's OWN subordinates are NOT touched (single-level, matching
// existing non-self-ref SetNull semantics).
// ═══════════════════════════════════════════════════════════════════════════════

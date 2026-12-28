//! A refused parent update leaves no cascade staged: an interactive
//! transaction stays open after a failed batch and can still commit.

use std::rc::Rc;
use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::write::DVal;
use shamir_types::access::Actor;
use shamir_types::types::value::QueryValue;

use super::support::{bind_fk_validator, insert_row, make_scope, read_first_field, FkTestResolver};
use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::execute_in_open_tx_unchecked as execute_in_open_tx;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{commit_interactive_tx, open_interactive_tx};
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::TableConfig;
use crate::validator::ValidatorRegistry;

#[tokio::test]
async fn a_non_finite_parent_value_stages_no_cascade() {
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
        9391,
        "child_fk_cascade_non_finite",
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
    let (scope, _) = make_scope(&resolver, "parent", &["id", "parent_id"]).await;
    insert_row(
        &resolver,
        "ip",
        "parent",
        scope.as_ref(),
        doc().set("id", 5).unwrap(),
    )
    .await;
    insert_row(
        &resolver,
        "ic",
        "child",
        scope.as_ref(),
        doc().set("parent_id", 5).unwrap(),
    )
    .await;

    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_update(
            "upd_parent",
            write::update("parent")
                .where_(filter::eq(scope.as_ref(), "id", 5_i64).unwrap())
                .set(doc().set("id", 7).unwrap())
                .scoped(Rc::clone(&scope)),
        )
        .unwrap();
    batch.scopes([wire_scope]);
    // The builders refuse a non-finite float: put it in after the build.
    let mut request = batch.build();
    for entry in request.queries.values_mut() {
        if let BatchOp::Update(update) = &mut entry.op {
            if let DVal::Map(set) = &mut update.set {
                for value in set.values_mut() {
                    *value = DVal::Float(f64::NAN);
                }
            }
        }
    }

    let repo = resolver.db.get_repo("default").unwrap();
    let (mut tx, _guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();
    let error = execute_in_open_tx(
        &request,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .expect_err("a non-finite value must be refused");
    assert_eq!(error.code(), Some("validation"), "{error:?}");
    commit_interactive_tx(&repo.core, tx).await.unwrap();

    assert_eq!(
        read_first_field(&resolver, "child", "parent_id").await,
        Some(QueryValue::Int(5))
    );
}

/// A null key references nothing: giving the parent a key does not claim the
/// children without a reference.
#[tokio::test]
async fn a_parent_that_gets_its_first_key_claims_no_children() {
    let db = DbInstance::with_repos(vec![RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    }])
    .await
    .unwrap();
    let registry = Arc::new(ValidatorRegistry::new());
    bind_fk_validator(
        &db,
        &registry,
        "child",
        9392,
        "child_fk_cascade_null_key",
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
    let (scope, _) = make_scope(&resolver, "parent", &["id", "name", "parent_id"]).await;
    let parent = doc().set("name", "keyless").unwrap();
    let parent = parent.set("id", QueryValue::Null).unwrap();
    insert_row(&resolver, "ip", "parent", scope.as_ref(), parent).await;
    let child = doc().set("parent_id", QueryValue::Null).unwrap();
    insert_row(&resolver, "ic", "child", scope.as_ref(), child).await;

    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_update(
            "upd_parent",
            write::update("parent")
                .where_(filter::eq(scope.as_ref(), "name", "keyless").unwrap())
                .set(doc().set("id", 7).unwrap())
                .scoped(Rc::clone(&scope)),
        )
        .unwrap();
    batch.scopes([default_repo_scope(&resolver.db).await]);
    execute_batch(&batch.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert_eq!(
        read_first_field(&resolver, "parent", "id").await,
        Some(QueryValue::Int(7))
    );
    assert_eq!(
        read_first_field(&resolver, "child", "parent_id").await,
        Some(QueryValue::Null)
    );
}

//! A null key references nothing: deleting a parent whose key is null leaves
//! the children with a null reference alone.

use std::rc::Rc;
use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::doc;
use shamir_query_builder::{filter, write};
use shamir_query_types::admin::FkAction;
use shamir_types::access::Actor;
use shamir_types::types::value::QueryValue;

use super::super::support::{
    bind_fk_validator, count_rows, insert_helper, make_scope, FkTestResolver,
};
use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::TableConfig;
use crate::validator::ValidatorRegistry;

/// One parent without a key, two children without a reference, one child of the
/// parent with key 1.
async fn delete_the_parent_without_a_key(on_delete: FkAction) -> (usize, usize) {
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
        "child_fk_null_key",
        "parent_id",
        "parent",
        "id",
        on_delete,
        true,
    )
    .await;
    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let (scope, _) = make_scope(&resolver, "parent", &["id", "name", "parent_id"]).await;
    for (name, key) in [("keyed", QueryValue::Int(1)), ("keyless", QueryValue::Null)] {
        let row = doc().set("name", name).unwrap().set("id", key).unwrap();
        insert_helper(&resolver, "parent", scope.as_ref(), row).await;
    }
    for reference in [QueryValue::Null, QueryValue::Null, QueryValue::Int(1)] {
        let row = doc().set("parent_id", reference).unwrap();
        insert_helper(&resolver, "child", scope.as_ref(), row).await;
    }

    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_delete(
            "del",
            write::delete("parent")
                .scoped(Rc::clone(&scope))
                .where_(filter::eq(scope.as_ref(), "name", "keyless").unwrap()),
        )
        .unwrap();
    batch.scopes([default_repo_scope(&resolver.db).await]);
    execute_batch(&batch.build(), &resolver, None, None, Actor::System, "test")
        .await
        .expect("nothing references the parent");
    (
        count_rows(&resolver, "parent").await,
        count_rows(&resolver, "child").await,
    )
}

#[tokio::test]
async fn cascade_spares_children_without_a_reference() {
    assert_eq!(
        delete_the_parent_without_a_key(FkAction::Cascade).await,
        (1, 3)
    );
}

#[tokio::test]
async fn restrict_does_not_refuse_for_children_without_a_reference() {
    assert_eq!(
        delete_the_parent_without_a_key(FkAction::Restrict).await,
        (1, 3)
    );
}

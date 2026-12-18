use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::query::Query;
use shamir_query_builder::select;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_types::access::Actor;

use crate::query::auth::SessionPermissions;
use crate::query::batch::{
    execute_batch_unchecked as execute_batch, execute_batch_with_permissions, BatchError,
};

use super::common::setup_metrics_resolver;
use crate::query::batch::tests::executor::common::default_repo_scope;

/// Dictionary over the `users` table's REAL interner: touch every spelling
/// the test seeds, filters or projects so the built records carry field IDs
/// that MATCH the table's published dictionary (the write boundary refuses
/// unregistered IDs).
async fn users_scope(
    resolver: &super::common::MetricsResolver,
    fields: &[&str],
) -> Rc<dyn FieldResolver> {
    let table = resolver
        .db
        .get_table(&resolver.repo, "users")
        .await
        .unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = write::LocalFieldDictionary::new();
    for name in fields {
        let key = interner.touch_ind(name).unwrap().into_key();
        dict.touch(name, FieldId::new(key.id()).unwrap())
            .expect("valid field id");
    }
    table.interner().persist().await.unwrap();
    let scope: Rc<dyn FieldResolver> = Rc::new(dict);
    scope
}

/// A fresh query bound to the interner-backed scope.
fn q(table: &str, scope: &Rc<dyn FieldResolver>) -> Query {
    Query::from(table).with_scope(Rc::clone(scope))
}

fn aggregate_read(scope: &Rc<dyn FieldResolver>, active: bool) -> Query {
    // Build the aggregate's FieldTarget from the real scope: the `age`
    // spelling resolves to the table interner's actual `FieldId`.
    let age = scope
        .field("age")
        .expect("age must resolve in the interner-backed scope");
    let age_path = IdPath::new(vec![age]).expect("single segment is nonempty");
    q("users", scope)
        .select([select::sum_of(
            FilterValue::field_ref(FieldTarget::Source(age_path)),
            0,
        )])
        .where_eq("active", active)
}

/// mutant: a recording path that never observes `total_nanos`, leaving it at
/// zero.
#[tokio::test]
async fn executions_errors_and_time_are_accounted_by_shape() {
    let resolver = setup_metrics_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver, &["active", "age"]).await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.insert(
        "seed",
        write::insert("users")
            .row(doc().set("active", true).unwrap().set("age", 5).unwrap())
            .row(doc().set("active", true).unwrap().set("age", 6).unwrap())
            .build(&*scope)
            .unwrap(),
    );
    execute_batch(
        &{
            seed.scopes([wire_scope.clone()]);
            seed.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    resolver.metrics.shape_stats().reset();
    assert_eq!(resolver.metrics.shape_stats().tracked(), 0);

    let mut reads = Batch::new();
    reads.id(2);
    reads.try_query("on", aggregate_read(&scope, true)).unwrap();
    reads
        .try_query("off", aggregate_read(&scope, false))
        .unwrap();
    execute_batch(
        &{
            reads.scopes([wire_scope.clone()]);
            reads.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    let snapshot = resolver.metrics.shape_stats().snapshot();
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.rows[0].1.executions, 2);
    assert_eq!(snapshot.rows[0].1.errors, 0);
    let key = snapshot.rows[0].0;
    let first_total = snapshot.rows[0].1.total_nanos;
    assert!(
        first_total > 0,
        "two executed reads must have accumulated shape time"
    );

    let mut malformed = Batch::new();
    malformed.id(3);
    malformed.insert(
        "malformed",
        write::insert("users")
            .row(
                doc()
                    .set("active", true)
                    .unwrap()
                    .set("age", "not a number")
                    .unwrap(),
            )
            .build(&*scope)
            .unwrap(),
    );
    execute_batch(
        &{
            malformed.scopes([wire_scope.clone()]);
            malformed.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    let mut failing = Batch::new();
    failing.id(4);
    failing
        .try_query("on", aggregate_read(&scope, true))
        .unwrap();
    assert!(execute_batch(
        &{
            failing.scopes([wire_scope.clone()]);
            failing.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test"
    )
    .await
    .is_err());

    let snapshot = resolver.metrics.shape_stats().snapshot();
    let row = snapshot
        .rows
        .iter()
        .find(|(row_key, _)| *row_key == key)
        .expect("the aggregate shape row must still be tracked");
    assert_eq!(row.1.executions, 3);
    assert_eq!(row.1.errors, 1);
    // the failing execution adds a non-negative elapsed; a zero-length execution is possible, so `>=` is the honest bound
    assert!(
        row.1.total_nanos >= first_total,
        "the failing execution adds a non-negative elapsed to {first_total}, got {}",
        row.1.total_nanos
    );
}

#[tokio::test]
async fn unknown_table_and_denied_read_never_create_shapes() {
    let resolver = setup_metrics_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    resolver.metrics.shape_stats().reset();

    let mut unknown = Batch::new();
    unknown.id(1);
    unknown
        .try_query("missing", Query::from("no_such_table"))
        .unwrap();
    let error = execute_batch(
        &{
            unknown.scopes([wire_scope.clone()]);
            unknown.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap_err();
    assert!(matches!(error, BatchError::QueryError { .. }));
    assert_eq!(resolver.metrics.shape_stats().tracked(), 0);
    assert!(resolver.metrics.shape_stats().snapshot().rows.is_empty());

    let permissions = SessionPermissions::build(&[]);
    let mut denied = Batch::new();
    denied.id(2);
    denied.try_query("users", Query::from("users")).unwrap();
    let error = execute_batch_with_permissions(
        &{
            denied.scopes([wire_scope.clone()]);
            denied.build()
        },
        &resolver,
        None,
        &permissions,
        "test",
    )
    .await
    .unwrap_err();
    assert!(matches!(error, BatchError::QueryError { .. }));
    assert_eq!(resolver.metrics.shape_stats().tracked(), 0);
    assert!(resolver.metrics.shape_stats().snapshot().rows.is_empty());
}

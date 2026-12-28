//! Tables of integers with foreign keys between them.

use std::rc::Rc;
use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::{self, doc, Doc};
use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::IdPath;
use shamir_tx::TxContext;
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use smallvec::smallvec;

use super::super::support::{intern_field_ids, make_scope, read_all_field, FkTestResolver};
use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{
    execute_batch_unchecked, execute_in_open_tx_unchecked, BatchError, BatchResponse,
};
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::TableConfig;
use crate::tx::RepoCore;
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::foreign_key::ForeignKeyRef;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::{ValidatorBinding, ValidatorRegistry, WriteOp};

const FIELDS: [&str; 4] = ["id", "k", "ref", "note"];

/// `child.field` refers to `parent.key`.
pub(super) struct Key {
    pub(super) child: &'static str,
    pub(super) field: &'static str,
    pub(super) parent: &'static str,
    pub(super) key: &'static str,
    pub(super) on_delete: FkAction,
    pub(super) on_update: FkAction,
}

pub(super) struct Tables {
    pub(super) resolver: FkTestResolver,
    pub(super) scope: Rc<dyn FieldResolver>,
}

impl Tables {
    pub(super) async fn new(names: &[&str], keys: &[Key]) -> Self {
        let db = DbInstance::with_repos(vec![RepoConfig {
            name: "default".to_string(),
            factory: BoxRepoFactory::in_memory(),
            tables: names.iter().map(|name| TableConfig::new(*name)).collect(),
        }])
        .await
        .unwrap();
        let registry = Arc::new(ValidatorRegistry::new());
        for (number, key) in keys.iter().enumerate() {
            let ids = intern_field_ids(&db, key.child, &[key.field, key.key]).await;
            let mut target = ForeignKeyRef::new(key.parent, ids[1]);
            target.on_delete = key.on_delete;
            target.on_update = key.on_update;
            let schema = SchemaValidator::new(vec![FieldRule {
                path: IdPath::new(vec![ids[0]]).unwrap(),
                ty: TypeTag::Int,
                constraints: Constraints {
                    foreign_key: Some(target),
                    nullable: true,
                    ..Default::default()
                },
                keyset_safe: false,
            }]);
            let validator_id = RecordId::from_ts(9_500 + number as i64);
            registry
                .register(validator_id, format!("key_{number}"), Arc::new(schema))
                .unwrap();
            let mut child = db.get_table("default", key.child).await.unwrap();
            child.set_validator_registry(Arc::clone(&registry));
            child
                .add_validator_binding(ValidatorBinding {
                    validator_id,
                    ops: smallvec![WriteOp::Insert, WriteOp::Update, WriteOp::Upsert],
                    priority: 1000,
                })
                .await
                .unwrap();
        }
        let resolver = FkTestResolver {
            db,
            repo: "default".to_string(),
            registry,
        };
        let (scope, _) = make_scope(&resolver, names[0], &FIELDS).await;
        Self { resolver, scope }
    }

    pub(super) fn core(&self) -> RepoCore {
        self.resolver.db.get_repo("default").unwrap().core.clone()
    }

    pub(super) async fn index(&self, table: &str, field: &str) {
        let table = self.resolver.db.get_table("default", table).await.unwrap();
        table.create_index("by_field", &[field]).await.unwrap();
    }

    async fn request(&self, mut batch: Batch) -> BatchRequest {
        batch.id(1);
        batch.scopes([default_repo_scope(&self.resolver.db).await]);
        batch.build()
    }

    pub(super) async fn run(&self, batch: Batch) -> Result<BatchResponse, BatchError> {
        let request = self.request(batch).await;
        execute_batch_unchecked(&request, &self.resolver, None, None, Actor::System, "test").await
    }

    pub(super) async fn run_in(
        &self,
        tx: &mut TxContext,
        batch: Batch,
    ) -> Result<BatchResponse, BatchError> {
        let request = self.request(batch).await;
        execute_in_open_tx_unchecked(
            &request,
            &self.resolver,
            None,
            None,
            &Actor::System,
            "test",
            tx,
        )
        .await
    }

    /// One insert, as a batch.
    pub(super) fn insert(&self, table: &str, row: &[(&str, i64)]) -> Batch {
        let mut batch = Batch::new();
        batch
            .try_insert(
                "insert",
                write::insert(table).row(fields(row)),
                self.scope.as_ref(),
            )
            .unwrap();
        batch
    }

    pub(super) async fn seed(&self, table: &str, row: &[(&str, i64)]) {
        self.run(self.insert(table, row)).await.unwrap();
    }

    /// The values of one field in all rows, in order; `None` is null.
    pub(super) async fn column(&self, table: &str, field: &str) -> Vec<Option<i64>> {
        let mut values: Vec<Option<i64>> = read_all_field(&self.resolver, table, field)
            .await
            .into_iter()
            .map(|value| match value {
                QueryValue::Int(value) => Some(value),
                QueryValue::Null => None,
                other => panic!("unexpected value {other:?}"),
            })
            .collect();
        values.sort_unstable();
        values
    }
}

pub(super) fn fields(row: &[(&str, i64)]) -> Doc {
    row.iter()
        .fold(doc(), |doc, (name, value)| doc.set(*name, *value).unwrap())
}

/// Whether the batch was refused with `code`, as a whole or as a transaction.
pub(super) fn refused_with(result: Result<BatchResponse, BatchError>, code: &str) -> bool {
    match result {
        Ok(response) => {
            let info = format!("{:?}", response.transaction);
            response
                .transaction
                .is_some_and(|transaction| !transaction.is_committed())
                || panic!("not refused: {info}")
        }
        Err(error) => {
            assert_eq!(error.code(), Some(code), "{error}");
            true
        }
    }
}

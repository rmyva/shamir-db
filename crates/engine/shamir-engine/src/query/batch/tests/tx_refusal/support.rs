use std::rc::Rc;
use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_builder::write::{self, doc};
use shamir_query_builder::Query;
use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_types::read::{FieldId, IdPath, OpSlot, ScopeTable};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use smallvec::{smallvec, SmallVec};

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{
    execute_batch_unchecked, execute_in_open_tx_unchecked, open_interactive_tx, BatchError,
    BatchResolver, TableResolver,
};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::foreign_key::ForeignKeyRef;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::{ValidatorBinding, ValidatorRegistry, WriteOp};

pub(super) struct Resolver {
    pub(super) db: DbInstance,
    registry: Arc<ValidatorRegistry>,
}

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table_ref: &TableRef) -> shamir_storage::error::DbResult<TableManager> {
        let mut table = self.db.get_table("default", &table_ref.table).await?;
        table.set_validator_registry(Arc::clone(&self.registry));
        Ok(table)
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(
        &self,
        _repo_name: &str,
    ) -> shamir_storage::error::DbResult<crate::tx::RepoCore> {
        Ok(self.db.get_repo("default").expect("repo").core.clone())
    }
}

/// Tables `parent(id)`, `child(parent_id -> parent.id)` and `items(id)`.
pub(super) struct Fixture {
    pub(super) resolver: Resolver,
    pub(super) scope: Rc<dyn FieldResolver>,
    wire_scope: ScopeTable,
    id: FieldId,
    parent_id: FieldId,
}

impl Fixture {
    pub(super) async fn new() -> Self {
        let tables = ["parent", "child", "items"];
        let db = DbInstance::with_repos(vec![RepoConfig {
            name: "default".to_string(),
            factory: BoxRepoFactory::in_memory(),
            tables: tables.into_iter().map(TableConfig::new).collect(),
        }])
        .await
        .unwrap();
        let table = db.get_table("default", "parent").await.unwrap();
        let interner = table.interner().get().await.unwrap();
        let intern = |name: &str| {
            let key = match interner.touch_ind(name).unwrap() {
                TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
            };
            FieldId::new(key).expect("nonzero field id")
        };
        let (id, parent_id) = (intern("id"), intern("parent_id"));
        table.interner().persist().await.unwrap();
        let scope: Rc<dyn FieldResolver> = Rc::new(
            LocalFieldDictionary::from_pairs(vec![("id", id), ("parent_id", parent_id)]).unwrap(),
        );
        let wire_scope = default_repo_scope(&db).await;
        Fixture {
            resolver: Resolver {
                db,
                registry: Arc::new(ValidatorRegistry::new()),
            },
            scope,
            wire_scope,
            id,
            parent_id,
        }
    }

    async fn bind(
        &self,
        table: &str,
        validator_no: i64,
        field: FieldId,
        constraints: Constraints,
        ops: SmallVec<[WriteOp; 4]>,
    ) {
        let schema = SchemaValidator::new(vec![FieldRule {
            path: IdPath::new(vec![field]).expect("path"),
            ty: TypeTag::Int,
            constraints,
            keyset_safe: false,
        }]);
        let validator_id = RecordId::from_ts(validator_no);
        self.resolver
            .registry
            .register(validator_id, format!("v{validator_no}"), Arc::new(schema))
            .unwrap();
        let mut manager = self.resolver.db.get_table("default", table).await.unwrap();
        manager.set_validator_registry(Arc::clone(&self.resolver.registry));
        manager
            .add_validator_binding(ValidatorBinding {
                validator_id,
                ops,
                priority: 1000,
            })
            .await
            .unwrap();
    }

    /// `child.parent_id` references `parent.id` with `ON UPDATE CASCADE`.
    pub(super) async fn bind_cascade(&self) {
        let constraints = Constraints {
            foreign_key: Some(ForeignKeyRef::with_on_update(
                "parent",
                self.id,
                FkAction::Cascade,
            )),
            nullable: true,
            ..Default::default()
        };
        self.bind(
            "child",
            1,
            self.parent_id,
            constraints,
            smallvec![WriteOp::Delete],
        )
        .await;
    }

    /// Writes to `table` accept only `allowed` in `id`.
    pub(super) async fn bind_allowed_ids(&self, table: &str, allowed: &[i64]) {
        let constraints = Constraints {
            one_of: Some(allowed.iter().map(|v| QueryValue::Int(*v)).collect()),
            ..Default::default()
        };
        self.bind(
            table,
            2,
            self.id,
            constraints,
            smallvec![WriteOp::Insert, WriteOp::Update],
        )
        .await;
    }

    pub(super) fn request(&self, mut batch: Batch) -> BatchRequest {
        batch.scopes([self.wire_scope.clone()]);
        batch.build()
    }

    pub(super) fn insert(&self, batch: &mut Batch, alias: &str, table: &str, id: i64) {
        batch
            .try_insert(
                alias,
                write::insert(table).row(doc().set("id", id).unwrap()),
                self.scope.as_ref(),
            )
            .unwrap();
    }

    /// Two inserts into `items`, `second` ordered after `first`.
    pub(super) fn two_inserts(&self, first: i64, second: i64) -> Batch {
        let mut batch = Batch::new();
        let head = batch
            .try_insert(
                "first",
                write::insert("items").row(doc().set("id", first).unwrap()),
                self.scope.as_ref(),
            )
            .unwrap();
        batch
            .try_insert_after(
                "second",
                write::insert("items").row(doc().set("id", second).unwrap()),
                self.scope.as_ref(),
                &[&head],
            )
            .unwrap();
        batch
    }

    /// Committed rows: `(table, id)` and one child of parent 5 per call.
    pub(super) async fn seed(&self, parents: &[i64]) {
        for parent in parents {
            let mut batch = Batch::new();
            self.insert(&mut batch, "p", "parent", *parent);
            self.autocommit(batch).await;
        }
        let mut batch = Batch::new();
        batch
            .try_insert(
                "c",
                write::insert("child").row(doc().set("parent_id", 5_i64).unwrap()),
                self.scope.as_ref(),
            )
            .unwrap();
        self.autocommit(batch).await;
    }

    pub(super) async fn autocommit(&self, batch: Batch) -> BatchResponse {
        execute_batch_unchecked(
            &self.request(batch),
            &self.resolver,
            None,
            None,
            Actor::System,
            "test",
        )
        .await
        .unwrap()
    }

    pub(super) async fn open(&self) -> (shamir_tx::TxContext, shamir_tx::SnapshotGuard) {
        let repo = self.resolver.db.get_repo("default").expect("repo");
        open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
            .await
            .unwrap()
    }

    pub(super) async fn run(
        &self,
        tx: &mut shamir_tx::TxContext,
        batch: Batch,
    ) -> Result<BatchResponse, BatchError> {
        execute_in_open_tx_unchecked(
            &self.request(batch),
            &self.resolver,
            None,
            None,
            &Actor::System,
            "test",
            tx,
        )
        .await
    }

    /// Committed rows of `table`, optionally with `field == value`.
    pub(super) async fn count(&self, table: &str, filter: Option<(&str, i64)>) -> usize {
        let mut query = Query::from(table).with_scope(Rc::clone(&self.scope));
        if let Some((field, value)) = filter {
            query = query.where_eq(field, value);
        }
        let mut batch = Batch::new();
        batch.try_query("q", query).unwrap();
        self.autocommit(batch).await.results[&OpSlot(0)]
            .records
            .len()
    }
}

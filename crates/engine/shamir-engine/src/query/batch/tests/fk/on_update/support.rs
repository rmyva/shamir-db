use std::rc::Rc;
use std::sync::Arc;

use num_bigint::BigInt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_builder::write::Doc;
use shamir_query_builder::Query;
use shamir_query_types::admin::FkAction;
use shamir_query_types::read::{FieldId, IdPath, OpSlot, QueryRecord};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::write::DVal;
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use smallvec::smallvec;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::table::TableManager;
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::foreign_key::ForeignKeyRef;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::{ValidatorBinding, ValidatorRegistry, WriteOp};

// ── Test resolver (mirrors fk_actions_tests / fk_restrict_tests) ─────────────

pub(super) struct FkTestResolver {
    pub(super) db: DbInstance,
    pub(super) repo: String,
    pub(super) registry: Arc<ValidatorRegistry>,
}

#[async_trait::async_trait]
impl TableResolver for FkTestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> shamir_storage::error::DbResult<TableManager> {
        let mut table = self.db.get_table(&self.repo, &table_ref.table).await?;
        table.set_validator_registry(Arc::clone(&self.registry));
        Ok(table)
    }
}

#[async_trait::async_trait]
impl BatchResolver for FkTestResolver {
    async fn resolve_repo(
        &self,
        _repo_name: &str,
    ) -> shamir_storage::error::DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo(&self.repo)
            .map(|repo| repo.core.clone())
            .ok_or_else(|| {
                shamir_storage::error::DbError::NotFound(format!("repo '{}' not found", self.repo))
            })
    }
}

/// Intern `names` into the repo's shared field interner (idempotent) and
/// persist, returning the `FieldId`s in the same order as `names`. All names
/// used by the FK fixtures (child field + referenced parent field) live in
/// the same per-repo interner, so interning through any table of the repo is
/// sufficient.
pub(super) fn intern_field_ids(db: &DbInstance, table_name: &str, names: &[&str]) -> Vec<FieldId> {
    let table = futures::executor::block_on(db.get_table("default", table_name)).unwrap();
    let interner = futures::executor::block_on(table.interner().get()).unwrap();
    let ids = names
        .iter()
        .map(|name| {
            let id = match interner.touch_ind(*name).unwrap() {
                TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
            };
            FieldId::new(id).expect("nonzero field id")
        })
        .collect();
    futures::executor::block_on(table.interner().persist()).unwrap();
    ids
}

/// Bind a `SchemaValidator` with a single FK field to a child table.
///
/// `validator_id` MUST be unique across the parallel test suite to avoid the
/// shared-registry collision flake (the registry is per-test here, but the
/// convention keeps the intent explicit and future-proofs shared registries).
#[allow(clippy::too_many_arguments)]
pub(super) fn bind_fk_validator(
    db: &DbInstance,
    registry: &Arc<ValidatorRegistry>,
    table_name: &str,
    validator_id: u64,
    validator_name: &str,
    field: &str,
    ref_table: &str,
    ref_field: &str,
    on_update: FkAction,
    nullable: bool,
) {
    let ids = intern_field_ids(db, table_name, &[field, ref_field]);
    let schema = SchemaValidator::new(vec![FieldRule {
        path: IdPath::new(vec![ids[0]]).expect("nonempty field path"),
        ty: TypeTag::Int,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::with_on_update(ref_table, ids[1], on_update)),
            required: !nullable,
            nullable,
            ..Default::default()
        },
        keyset_safe: false,
    }]);

    let validator_id = RecordId::from_ts(validator_id as i64);
    registry
        .register(validator_id, validator_name, Arc::new(schema))
        .unwrap();

    let binding = ValidatorBinding {
        validator_id,
        ops: smallvec![WriteOp::Delete],
        priority: 1000,
    };

    let mut table = futures::executor::block_on(db.get_table("default", table_name)).unwrap();
    table.set_validator_registry(Arc::clone(registry));
    futures::executor::block_on(table.add_validator_binding(binding)).unwrap();
}

/// Touch `fields` into the repo interner (idempotent) and build a
/// dictionary scope for lowering textual doc/filter keys to field IDs.
/// Returns the scope plus the touched IDs in the same order as `fields`.
pub(super) async fn make_scope(
    resolver: &FkTestResolver,
    table: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, Vec<FieldId>) {
    let tbl = resolver.db.get_table(&resolver.repo, table).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut pairs = Vec::with_capacity(fields.len());
    let mut ids = Vec::with_capacity(fields.len());
    for name in fields {
        let id = match interner.touch_ind(*name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        let fid = FieldId::new(id).expect("nonzero field id");
        pairs.push((*name, fid));
        ids.push(fid);
    }
    tbl.interner().persist().await.unwrap();
    let dict = LocalFieldDictionary::from_pairs(pairs).unwrap();
    let resolver: Rc<dyn FieldResolver> = Rc::new(dict);
    (resolver, ids)
}

/// Read one row value out of a numeric result record by field ID.
fn record_field_value(record: &QueryRecord, field: FieldId) -> Option<QueryValue> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => map.get(&field).map(|v| dval_to_qv(field, v)),
        QueryRecord::IdBytes(bytes) => match wire_decode::<DVal>(bytes.as_ref()) {
            Ok(DVal::Map(map)) => map.get(&field).map(|v| dval_to_qv(field, v)),
            Ok(other) => panic!(
                "unexpected decoded IdBytes row for field id {}: {other:?}",
                field.get()
            ),
            Err(e) => panic!(
                "failed to decode IdBytes record for field id {}: {e}",
                field.get()
            ),
        },
        other => panic!(
            "unexpected result record shape for field id {}: {other:?}",
            field.get()
        ),
    }
}

/// Convert a numeric row scalar back into a `QueryValue` for assertions.
fn dval_to_qv(field: FieldId, value: &DVal) -> QueryValue {
    match value {
        DVal::Null => QueryValue::Null,
        DVal::Bool(b) => QueryValue::Bool(*b),
        DVal::Int(i) => QueryValue::Int(*i),
        DVal::Float(f) => QueryValue::F64(*f),
        DVal::String(s) => QueryValue::Str(s.clone()),
        DVal::Uint(u) => QueryValue::Big(BigInt::from(*u)),
        other => panic!(
            "unexpected row scalar for field id {}: {other:?}",
            field.get()
        ),
    }
}

/// Count rows in a table via a read query.
pub(super) async fn count_rows(resolver: &FkTestResolver, table_name: &str) -> usize {
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, _) = make_scope(resolver, table_name, &[]).await;
    let mut b = Batch::new();
    b.id(9999);
    b.try_query(
        "count",
        Query::from(table_name).with_scope(Rc::clone(&scope)),
    )
    .unwrap();
    b.scopes([wire_scope.clone()]);
    let req = b.build();
    let resp = execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    resp.results[&OpSlot(0)].records.len()
}

/// Read a single field value from the first row of a table.
pub(super) async fn read_first_field(
    resolver: &FkTestResolver,
    table_name: &str,
    field: &str,
) -> Option<QueryValue> {
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, ids) = make_scope(resolver, table_name, &[field]).await;
    let mut b = Batch::new();
    b.id(9998);
    b.try_query("q", Query::from(table_name).with_scope(scope))
        .unwrap();
    b.scopes([wire_scope.clone()]);
    let req = b.build();
    let resp = execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let records = &resp.results[&OpSlot(0)].records;
    if records.is_empty() {
        return None;
    }
    record_field_value(&records[0], ids[0])
}

/// Read a field value from every row of a table (preserving order).
pub(super) async fn read_field_all(
    resolver: &FkTestResolver,
    table_name: &str,
    field: &str,
) -> Vec<QueryValue> {
    let wire_scope = default_repo_scope(&resolver.db).await;
    let (scope, ids) = make_scope(resolver, table_name, &[field]).await;
    let mut b = Batch::new();
    b.id(9997);
    b.try_query("q", Query::from(table_name).with_scope(scope))
        .unwrap();
    b.scopes([wire_scope.clone()]);
    let req = b.build();
    let resp = execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    resp.results[&OpSlot(0)]
        .records
        .iter()
        .map(|r| record_field_value(r, ids[0]).unwrap_or(QueryValue::Null))
        .collect()
}

/// Insert a single row into `table` through the explicit dictionary scope.
pub(super) async fn insert_row(
    resolver: &FkTestResolver,
    alias: &str,
    table: &str,
    scope: &dyn FieldResolver,
    doc: Doc,
) {
    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut b = Batch::new();
    b.id(0);
    b.try_insert(alias, write::insert(table).row(doc), scope)
        .unwrap();
    b.scopes([wire_scope.clone()]);
    let req = b.build();
    execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
}

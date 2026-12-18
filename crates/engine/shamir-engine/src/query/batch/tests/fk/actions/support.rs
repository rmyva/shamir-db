use std::rc::Rc;
use std::sync::Arc;

use num_bigint::BigInt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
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
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::foreign_key::ForeignKeyRef;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::{ValidatorBinding, ValidatorRegistry, WriteOp};

// ── Test resolver (same as fk_restrict_tests) ────────────────────────────────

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

/// Bind a SchemaValidator with a single FK field to a child table.
#[allow(clippy::too_many_arguments)]
pub(super) fn bind_fk_validator(
    db: &DbInstance,
    registry: &Arc<ValidatorRegistry>,
    table_name: &str,
    validator_name: &str,
    field: &str,
    ref_table: &str,
    ref_field: &str,
    on_delete: FkAction,
    nullable: bool,
) {
    let ids = intern_field_ids(db, table_name, &[field, ref_field]);
    let schema = SchemaValidator::new(vec![FieldRule {
        path: IdPath::new(vec![ids[0]]).expect("nonempty field path"),
        ty: TypeTag::Int,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::with_on_delete(ref_table, ids[1], on_delete)),
            required: !nullable,
            nullable,
            ..Default::default()
        },
        keyset_safe: false,
    }]);

    let validator_id = RecordId::from_ts(9001);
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
/// dictionary scope for lowering textual doc/filter keys to FK1 field IDs.
/// Returns the scope plus the touched IDs in the same order as `fields`.
pub(super) async fn make_scope(
    resolver: &FkTestResolver,
    table: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, Vec<FieldId>) {
    make_scope_for(&resolver.db, &resolver.repo, table, fields).await
}

/// Same as `make_scope` but takes the db instance and repo name directly,
/// so callers with a resolver of a different concrete type can reuse it.
pub(super) async fn make_scope_for(
    db: &DbInstance,
    repo: &str,
    table: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, Vec<FieldId>) {
    let tbl = db.get_table(repo, table).await.unwrap();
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
    // Explicit trait-object coercion: every caller stores the scope as
    // `Rc<dyn FieldResolver>` so `.scoped()` / `.with_scope()` see the trait
    // object, not the concrete dictionary type.
    let scope: Rc<dyn FieldResolver> = Rc::new(dict);
    (scope, ids)
}

/// Read one row value out of a numeric result record by FK1 field ID.
fn record_field_value(record: &QueryRecord, field: FieldId) -> Option<QueryValue> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => map.get(&field).map(|v| dval_to_qv(field, v)),
        QueryRecord::IdBytes(bytes) => {
            let row: DVal = wire_decode(bytes.as_ref())
                .unwrap_or_else(|e| panic!("failed to decode IdBytes row: {e}"));
            match row {
                DVal::Map(ref map) => map.get(&field).map(|v| dval_to_qv(field, v)),
                other => panic!(
                    "unexpected IdBytes row shape for field id {}: {other:?}",
                    field.get()
                ),
            }
        }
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
    let (scope, _) = make_scope(resolver, table_name, &[]).await;
    let mut b = Batch::new();
    b.id(9999);
    b.try_query(
        "count",
        Query::from(table_name).with_scope(Rc::clone(&scope)),
    )
    .unwrap();
    let req = {
        b.scopes([default_repo_scope(&resolver.db).await]);
        b.build()
    };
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
    let (scope, ids) = make_scope(resolver, table_name, &[field]).await;
    let mut b = Batch::new();
    b.id(9998);
    b.try_query("q", Query::from(table_name).with_scope(scope))
        .unwrap();
    let req = {
        b.scopes([default_repo_scope(&resolver.db).await]);
        b.build()
    };
    let resp = execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let records = &resp.results[&OpSlot(0)].records;
    if records.is_empty() {
        return None;
    }
    record_field_value(&records[0], ids[0])
}

// ═══════════════════════════════════════════════════════════════════════════════
// CASCADE: delete parent → child also deleted
// ═══════════════════════════════════════════════════════════════════════════════
// ── local helpers ────────────────────────────────────────────────────────────

/// Insert a single row (mirrors fk_on_update_tests::insert_row but local to
/// this file to avoid a cross-file dependency).
pub(super) async fn insert_helper(
    resolver: &FkTestResolver,
    table: &str,
    scope: &dyn FieldResolver,
    doc: Doc,
) {
    let mut b = Batch::new();
    b.id(0);
    b.try_insert("ins", write::insert(table).row(doc), scope)
        .unwrap();
    let req = {
        b.scopes([default_repo_scope(&resolver.db).await]);
        b.build()
    };
    execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
}

/// Read a field value from every row of a table (mirrors fk_on_update_tests).
pub(super) async fn read_all_field(
    resolver: &FkTestResolver,
    table_name: &str,
    field: &str,
) -> Vec<QueryValue> {
    let (scope, ids) = make_scope(resolver, table_name, &[field]).await;
    let mut b = Batch::new();
    b.id(9996);
    b.try_query("q", Query::from(table_name).with_scope(scope))
        .unwrap();
    let req = {
        b.scopes([default_repo_scope(&resolver.db).await]);
        b.build()
    };
    let resp = execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    resp.results[&OpSlot(0)]
        .records
        .iter()
        .map(|r| record_field_value(r, ids[0]).unwrap_or(QueryValue::Null))
        .collect()
}

// ═══════════════════════════════════════════════════════════════════════════════
// F-53c — index fast-path vs scan-fallback equivalence for CASCADE / SET NULL.
//
// `fk_actions.rs::index_candidate_ids` (the F-53c index fast-path) and the
// `list_stream_tx` scan fallback MUST produce byte-for-byte identical results:
// the same rows deleted (CASCADE) or nulled (SET NULL), the same survivors,
// whether or not a supporting single-field index exists on the child FK
// column. These tests pin that equivalence by running the SAME scenario twice
// — once with NO index (scan path) and once WITH a supporting index (fast
// path) — and asserting identical final state. A third test pins the
// "no staged writes" correctness gate: with an index present AND a staged
// child insert in the SAME tx, the fast-path must NOT engage (the index is
// committed-only and would miss the staged row); the tx-aware scan fallback
// runs instead and correctly cascades the staged child too.
// ═══════════════════════════════════════════════════════════════════════════════

/// Build the shared CASCADE scenario: parent rows {1,2,3}; child rows where
/// four reference parent id=1 (the cascade target) and one each reference
/// id=2 / id=3 (must survive). When `with_index` is true a single-field
/// index is created on `child.parent_id` so the F-53c fast-path engages (the
/// fresh autocommit tx has no staged child writes).
pub(super) async fn build_cascade_index_scenario(with_index: bool) -> FkTestResolver {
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
        "child_fk_cascade_idx",
        "parent_id",
        "parent",
        "id",
        FkAction::Cascade,
        true,
    );

    let resolver = FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
    };
    let (scope, _) = make_scope(&resolver, "parent", &["id", "name", "cid", "parent_id"]).await;

    for pid in [1_i64, 2, 3] {
        insert_helper(
            &resolver,
            "parent",
            scope.as_ref(),
            doc()
                .set("id", pid)
                .unwrap()
                .set("name", format!("p{pid}"))
                .unwrap(),
        )
        .await;
    }
    let mut cid = 100_i64;
    for _ in 0..4 {
        insert_helper(
            &resolver,
            "child",
            scope.as_ref(),
            doc()
                .set("cid", cid)
                .unwrap()
                .set("parent_id", 1_i64)
                .unwrap(),
        )
        .await;
        cid += 1;
    }
    insert_helper(
        &resolver,
        "child",
        scope.as_ref(),
        doc()
            .set("cid", cid)
            .unwrap()
            .set("parent_id", 2_i64)
            .unwrap(),
    )
    .await;
    cid += 1;
    insert_helper(
        &resolver,
        "child",
        scope.as_ref(),
        doc()
            .set("cid", cid)
            .unwrap()
            .set("parent_id", 3_i64)
            .unwrap(),
    )
    .await;

    if with_index {
        let child_table = resolver.db.get_table("default", "child").await.unwrap();
        child_table
            .create_index("idx_child_parent_id", &["parent_id"])
            .await
            .expect("index creation");
    }

    resolver
}

/// Assert the post-cascade invariant for `build_cascade_index_scenario`:
/// parent 1 + its 4 children gone; parents 2,3 survive with one child each.
pub(super) async fn assert_cascade_scenario_result(resolver: &FkTestResolver) {
    assert_eq!(count_rows(resolver, "parent").await, 2);
    assert_eq!(count_rows(resolver, "child").await, 2);
    let mut surviving: Vec<i64> = read_all_field(resolver, "child", "parent_id")
        .await
        .into_iter()
        .filter_map(|v| match v {
            QueryValue::Int(i) => Some(i),
            _ => None,
        })
        .collect();
    surviving.sort_unstable();
    assert_eq!(
        surviving,
        [2, 3],
        "only the children referencing parents 2 and 3 should survive"
    );
}

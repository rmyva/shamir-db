//! B14 regressions: execution-local SELECT references and parameters.
//!
//! FK1 migration note: field spellings are lowered through a
//! [`LocalFieldDictionary`] backed by the `rows` table's REAL interner
//! (`touch_ind`), so every [`FieldId`] carried by seed rows, query/filter
//! refs and projections matches the table's published dictionary. Per design
//! §C (`field-id-wire.md`), in-process results stay the engine's local
//! name-keyed [`QueryRecord::Direct`] rows — the row BIN is only chosen at
//! the final wire projection — so assertions use the standard named
//! getters.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::{select, val, write, Query};
use shamir_query_types::batch::{BatchLimits, BatchPlanner};
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot, OutputSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::types::value::QueryValue;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{execute_batch_unchecked, BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};

// ── interner-backed dictionary scope ────────────────────────────────

/// Dictionary over the `rows` table's REAL interner: touch every spelling
/// the test seeds, filters or projects so the built records carry field IDs
/// that MATCH the table's published dictionary (the write boundary refuses
/// unregistered IDs).
async fn rows_scope(resolver: &Resolver, fields: &[&str]) -> Rc<dyn FieldResolver> {
    let table = resolver.db.get_table("default", "rows").await.unwrap();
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

/// Column reference resolved through the interner-backed scope.
fn colf(scope: &dyn FieldResolver, name: &str) -> shamir_query_types::filter::FilterValue {
    val::col(scope, name).expect("field must resolve in the interner-backed scope")
}

/// Op-slot reference to row 0's projected output column 0 (the producing
/// query's explicit single-field projection), resolved through the scope.
///
/// Step-shape note (design §C, `field-id-wire.md`): selected projected
/// columns are referenced through [`NavStepInput::Output`] — projected
/// columns live in the output-slot namespace, which `Field` (field-spelling)
/// steps must never scan across; `ref_nav` reaches them only through
/// `NavStep::ProjectedColumn`. The engine keeps producer rows navigable
/// until all refs finish and only chooses the row BIN at the final wire
/// projection.
fn qref_row0_output(op: u64, scope: &dyn FieldResolver) -> shamir_query_types::filter::FilterValue {
    val::qref(op, scope, [NavStepInput::Index(0), NavStepInput::Output(0)])
        .expect("field must resolve in the interner-backed scope")
}

/// Integer read of output slot `slot` on an in-process projection row
/// (design §C: projection rows are slot-keyed until the final wire
/// projection).
fn projection_i64(record: &QueryRecord, slot: u64) -> Option<i64> {
    match record {
        QueryRecord::Projection(map, _) => match map.get(&OutputSlot(slot)) {
            Some(DVal::Int(v)) => Some(*v),
            Some(other) => panic!("output slot {slot} is not an i64, got {other:?}"),
            None => None,
        },
        other => panic!(
            "in-process projection results must be slot-keyed Projection rows, got {other:?}"
        ),
    }
}

struct Resolver {
    db: DbInstance,
}

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.db.get_table("default", &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo("default")
            .map(|repo| repo.core.clone())
            .ok_or_else(|| DbError::NotFound("default repo".into()))
    }
}

async fn setup() -> (Resolver, Rc<dyn FieldResolver>) {
    let db = DbInstance::with_repos(vec![RepoConfig {
        name: "default".into(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("rows")],
    }])
    .await
    .unwrap();
    let resolver = Resolver { db };
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = rows_scope(&resolver, &["v", "m"]).await;
    let mut seed = Batch::new();
    seed.insert(
        "seed",
        write::insert("rows")
            .row(write::doc().set("v", 3).unwrap().set("m", 7).unwrap())
            .build(&*scope)
            .unwrap(),
    );
    execute_batch_unchecked(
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
    (resolver, scope)
}

/// Red before B14: SELECT contributes no DAG edge and evaluates with empty
/// refs. Function SELECT rows are name-keyed under the function's own name;
/// q1's plain field projection stays a local Direct (name-keyed) row
/// in-process (design §C: the row BIN is chosen only at final wire
/// projection).
#[tokio::test]
async fn select_arithmetic_ref_is_staged_and_resolved() {
    let (resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut batch = Batch::new();
    // Deliberately insert the consumer first: incidental insertion order
    // cannot hide a missing dependency. q2 is declared first (slot 0) and
    // references q1, which lands in slot 1 of this fresh batch.
    let q2 = batch
        .try_query(
            "q2",
            q("rows", &scope).select([select::func(
                "math/max",
                [val::add(colf(&*scope, "v"), qref_row0_output(1, &*scope))],
                0,
            )]),
        )
        .unwrap();
    let q1 = batch
        .try_query(
            "q1",
            q("rows", &scope).select([select::field(&*scope, "m").unwrap()]),
        )
        .unwrap();
    assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
    let request = {
        batch.scopes([wire_scope.clone()]);
        batch.build()
    };
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();
    let stage = |slot: OpSlot| {
        plan.stages
            .iter()
            .position(|stage| stage.contains(&slot))
            .unwrap()
    };
    assert!(stage(OpSlot(q2.slot())) > stage(OpSlot(q1.slot())));
    let response = execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
    assert_eq!(
        response.results[&OpSlot(q2.slot())].records[0].get_value_i64("math/max"),
        Some(10)
    );
    // q1's projection row stays a slot-keyed Projection row in-process.
    assert_eq!(
        projection_i64(&response.results[&OpSlot(q1.slot())].records[0], 0),
        Some(7)
    );
}

#[tokio::test]
async fn repeated_batch_select_query_ref_uses_current_execution() {
    let (resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    for (field, expected) in [("m", 7), ("v", 3)] {
        let mut batch = Batch::new();
        let q2 = batch
            .try_query(
                "q2",
                q("rows", &scope).select([select::func(
                    "math/max",
                    [qref_row0_output(1, &*scope)],
                    0,
                )]),
            )
            .unwrap();
        let q1 = batch
            .try_query(
                "q1",
                q("rows", &scope).select([select::field_as(&*scope, field, 0).unwrap()]),
            )
            .unwrap();
        assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
        let response = execute_batch_unchecked(
            &{
                batch.scopes([wire_scope.clone()]);
                batch.build()
            },
            &resolver,
            None,
            None,
            Actor::System,
            "test",
        )
        .await
        .unwrap();
        // q1's projection row stays a slot-keyed Projection row in-process;
        // the projected field occupies output slot 0 by declaration order.
        assert_eq!(
            projection_i64(&response.results[&OpSlot(q1.slot())].records[0], 0),
            Some(expected)
        );
        assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
        assert_eq!(
            response.results[&OpSlot(q2.slot())].records[0].get_value_i64("math/max"),
            Some(expected)
        );
    }
}

/// Red before B14: both tags were Null. Exact per-iteration outputs also
/// catch a projection/parameter snapshot reused from the first iteration.
/// The function SELECT row stays name-keyed under the function's own name.
#[tokio::test]
async fn foreach_select_params_are_fresh_per_iteration() {
    let (resolver, _scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut body = Batch::new();
    let tagged = body
        .try_query(
            "tagged",
            Query::from("rows").select([select::func("math/max", [val::param(0)], 0)]),
        )
        .unwrap();
    let mut outer = Batch::new();
    let loop_op = outer.for_each("loop", vec![val::lit(1), val::lit(2)], 0, body.build());
    let response = execute_batch_unchecked(
        &{
            outer.scopes([wire_scope.clone()]);
            outer.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
    let value = response.results[&OpSlot(loop_op.slot())]
        .value
        .clone()
        .expect("loop op must carry a result value");
    let QueryResultValue::Loop(iterations) = value
        .resolve(QueryResultValueKind::Loop)
        .expect("loop value kind")
    else {
        panic!("expected iteration list");
    };
    assert_eq!(iterations.len(), 2);
    for (iteration, expected) in iterations.iter().zip([1, 2]) {
        let result = iteration
            .get(&OpSlot(tagged.slot()))
            .expect("each iteration must carry the body op's result");
        assert_eq!(result.records.len(), 1);
        let tag = result.records[0]
            .get_value_owned("math/max")
            .expect("projected row must carry the function output");
        assert_eq!(tag, QueryValue::Int(expected));
    }
}

/// Red before B14: the function slot in aggregate.rs emitted Null even
/// though q1 had completed. Also exercises GROUP BY's context forwarding.
/// Aggregate/function rows fall back to name-keyed records (derived labels:
/// `count` for COUNT(*), the function's own name for a scalar function).
#[tokio::test]
async fn aggregate_select_function_argument_resolves_query_ref() {
    let (resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    for grouped in [false, true] {
        let mut batch = Batch::new();
        let mut query = q("rows", &scope).select([
            select::count_all(0),
            select::func("math/max", [qref_row0_output(1, &*scope)], 1),
        ]);
        if grouped {
            query = query.group_by("v");
        }
        let q2 = batch.try_query("q2", query).unwrap();
        let q1 = batch
            .try_query(
                "q1",
                q("rows", &scope).select([select::field(&*scope, "m").unwrap()]),
            )
            .unwrap();
        assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
        let response = execute_batch_unchecked(
            &{
                batch.scopes([wire_scope.clone()]);
                batch.build()
            },
            &resolver,
            None,
            None,
            Actor::System,
            "test",
        )
        .await
        .unwrap();
        assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
        let record = &response.results[&OpSlot(q2.slot())].records[0];
        assert_eq!(projection_i64(record, 0), Some(1), "count output slot 0");
        assert_eq!(projection_i64(record, 1), Some(7), "math/max output slot 1");
    }
}

/// Dependency extraction includes AggregateFn parameters even though the
/// current aggregate validator still requires literal parameters.
#[tokio::test]
async fn aggregate_parameters_contribute_select_dependencies() {
    let (_resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&_resolver.db).await;
    let mut batch = Batch::new();
    let q2 = batch
        .try_query(
            "q2",
            q("rows", &scope).select([select::agg_fn_with_args(
                &*scope,
                "percentile",
                "v",
                0,
                [qref_row0_output(1, &*scope)],
            )
            .unwrap()]),
        )
        .unwrap();
    let q1 = batch
        .try_query(
            "q1",
            q("rows", &scope).select([select::field(&*scope, "m").unwrap()]),
        )
        .unwrap();
    assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
    let request = {
        batch.scopes([wire_scope.clone()]);
        batch.build()
    };
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();
    assert!(plan.dependencies[&OpSlot(q2.slot())].contains(&OpSlot(q1.slot())));
}

//! B14-3: per-row aggregate expressions in real batch executions.
//!
//! FK1 migration note: field spellings are lowered through a
//! [`LocalFieldDictionary`] backed by the `rows` table's REAL interner
//! (`touch_ind`), so every [`FieldId`] carried by seed rows, query/filter
//! refs and projections matches the table's published dictionary.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::{select, val, write, Query};
use shamir_query_types::batch::{BatchLimits, BatchPlanner};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot, OutputSlot, PlanType, QueryRecord, SelectItem};
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{execute_batch_unchecked, BatchResolver, TableResolver};
use crate::query::filter::eval_context::FilterContext;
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
fn colf(scope: &dyn FieldResolver, name: &str) -> FilterValue {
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
fn qref_row0_output(slot: u64, scope: &dyn FieldResolver) -> FilterValue {
    val::qref(
        slot,
        scope,
        [NavStepInput::Index(0), NavStepInput::Output(0)],
    )
    .expect("field must resolve in the interner-backed scope")
}

/// Read the value at output-slot `slot` on a slot-keyed projection row.
///
/// Design §C (`field-id-wire.md`) keeps slot-valued projections in the
/// execution frame until the final wire projection; §14 carries them as
/// tag-23 `Projection` rows keyed by output slot. §6 assigns every
/// aggregate/function select item its select-item ordinal as output slot,
/// and the default labels (`sum`, `avg`, …) are client-side display only. A
/// named `Direct` map here would mean the local map shape leaked instead of
/// the slot-keyed projection.
fn slot_value(record: &QueryRecord, slot: u64) -> Option<&DVal> {
    match record {
        QueryRecord::Projection(values, _) => values.get(&OutputSlot(slot)),
        other => panic!(
            "aggregate/function output rows must be slot-keyed Projection rows, \
             got {other:?}"
        ),
    }
}

/// Integer view of output slot `slot`; refuses any non-`DVal::Int` value.
fn slot_i64(record: &QueryRecord, slot: u64) -> Option<i64> {
    match slot_value(record, slot) {
        Some(DVal::Int(value)) => Some(*value),
        Some(other) => panic!("output slot {slot} is not an i64, got {other:?}"),
        None => None,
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
    let scope = rows_scope(&resolver, &["v", "m", "g"]).await;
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

/// Consumer-first insertion must still stage both expression aggregate paths
/// after q1. Before the fix the per-row input is ignored (All is not numeric).
#[tokio::test]
async fn sum_input_query_ref_is_ordered_and_resolved_grouped_and_ungrouped() {
    let (resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    for grouped in [false, true] {
        let mut batch = Batch::new();
        // q2 is declared first (slot 0) and references q1, which lands in
        // slot 1 of this fresh batch — slots are assigned in declaration
        // order, so the consumer can name its producer before registration.
        let mut query = q("rows", &scope).select([select::sum_of(
            val::mul(colf(&*scope, "v"), qref_row0_output(1, &*scope)),
            0,
        )]);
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
        let response =
            execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test")
                .await
                .unwrap();
        assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
        assert_eq!(
            slot_i64(&response.results[&OpSlot(q2.slot())].records[0], 0),
            Some(21),
        );
    }
}

/// Interleaved rows accumulate independently in each group, irrespective of
/// scan order. Before the fix expression SUMs used All and returned zero.
#[tokio::test]
async fn grouped_expression_sums_accumulate_multiple_rows_without_group_leakage() {
    let (resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut batch = Batch::new();
    batch.insert(
        "seed_groups",
        write::insert("rows")
            .rows([
                write::doc()
                    .set("g", "a")
                    .unwrap()
                    .set("v", 2)
                    .unwrap()
                    .set("m", 3)
                    .unwrap(),
                write::doc()
                    .set("g", "b")
                    .unwrap()
                    .set("v", 5)
                    .unwrap()
                    .set("m", 2)
                    .unwrap(),
                write::doc()
                    .set("g", "a")
                    .unwrap()
                    .set("v", 4)
                    .unwrap()
                    .set("m", 3)
                    .unwrap(),
                write::doc()
                    .set("g", "b")
                    .unwrap()
                    .set("v", 7)
                    .unwrap()
                    .set("m", 2)
                    .unwrap(),
            ])
            .build(&*scope)
            .unwrap(),
    );
    execute_batch_unchecked(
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

    let mut read = Batch::new();
    let totals = read
        .try_query(
            "totals",
            q("rows", &scope)
                .select([
                    select::field(&*scope, "g").unwrap(),
                    select::sum_of(val::mul(colf(&*scope, "v"), colf(&*scope, "m")), 0),
                    select::count_of(colf(&*scope, "g"), 0),
                ])
                .group_by("g"),
        )
        .unwrap();
    let response = execute_batch_unchecked(
        &{
            read.scopes([wire_scope.clone()]);
            read.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
    let records = &response.results[&OpSlot(totals.slot())].records;
    // setup's original row is the NULL-key group; neither named group may absorb it.
    assert_eq!(records.len(), 3);
    for (group, total, count) in [
        (DVal::String("a".into()), 18, 2),
        (DVal::String("b".into()), 24, 2),
        (DVal::Null, 21, 0),
    ] {
        let matching = records
            .iter()
            .filter(|record| slot_value(record, 0) == Some(&group))
            .collect::<Vec<_>>();
        assert_eq!(matching.len(), 1);
        assert_eq!(slot_i64(matching[0], 1), Some(total));
        assert_eq!(slot_i64(matching[0], 2), Some(count));
    }
}

/// Reusing the body's query must not reuse the first iteration's bindings.
/// Small integer arithmetic and these averages are exactly representable.
#[tokio::test]
async fn foreach_avg_input_uses_current_multiplier() {
    let (resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut body = Batch::new();
    let mean = body
        .try_query(
            "mean",
            q("rows", &scope).select([select::avg_of(
                val::mul(colf(&*scope, "v"), val::param(0)),
                0,
            )]),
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
    for (iteration, expected) in iterations.iter().zip([DVal::Float(3.0), DVal::Float(6.0)]) {
        let mean_result = iteration
            .get(&OpSlot(mean.slot()))
            .expect("each iteration must carry the body op's result");
        assert_eq!(mean_result.records.len(), 1);
        let average = slot_value(&mean_result.records[0], 0)
            .expect("aggregate row must carry the average at OutputSlot(0)");
        assert_eq!(average, &expected, "per-iteration average must be exact");
    }
}

/// Factory fraction is not an extra per-row operand. Input and configuration
/// bind separately, and the exact one-row percentile is the transformed value.
#[tokio::test]
async fn funclib_input_is_separate_from_factory_args() {
    let (resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut batch = Batch::new();
    let q2 = batch
        .try_query(
            "q2",
            q("rows", &scope).select([select::agg_fn_with_args_of(
                "percentile",
                val::mul(colf(&*scope, "v"), qref_row0_output(1, &*scope)),
                0,
                [val::lit(0.5)],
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
    assert_eq!(
        slot_i64(&response.results[&OpSlot(q2.slot())].records[0], 0),
        Some(21),
    );
}

/// A populated sorted index is eligible for field MIN/MAX, but an explicit
/// input must override that field in both execution and EXPLAIN. Hand oracle:
/// v = [3, 8, 5], -2 * v = [-6, -16, -10], so MIN = -16 and MAX = -6.
/// Without the four input guards execution returns 3/8 and EXPLAIN advertises
/// MinMaxIndex. The field-only controls ensure the shortcut is really eligible.
/// The single select item is read at OutputSlot(0) (§6/§14; labels are
/// client-side only).
#[tokio::test]
async fn min_max_expression_overrides_indexed_field_and_explain_shortcut() {
    let (resolver, scope) = setup().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut seed = Batch::new();
    seed.insert(
        "more_rows",
        write::insert("rows")
            .rows([
                write::doc().set("v", 8).unwrap(),
                write::doc().set("v", 5).unwrap(),
            ])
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
    let table = resolver.db.get_table("default", "rows").await.unwrap();
    table.create_sorted_index("by_v", &["v"]).await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    for (mut item, field_extreme, expression_extreme) in [
        (select::min(&*scope, "v", 0).unwrap(), 3, -16),
        (select::max(&*scope, "v", 0).unwrap(), 8, -6),
    ] {
        let field_query = q("rows", &scope).select([item.clone()]).build().unwrap();
        let field_result = table.read(&field_query, &ctx).await.unwrap();
        assert_eq!(field_result.records.len(), 1);
        assert_eq!(slot_i64(&field_result.records[0], 0), Some(field_extreme));
        let field_explain = q("rows", &scope)
            .select([item.clone()])
            .explain()
            .build()
            .unwrap();
        let field_plan = table.read(&field_explain, &ctx).await.unwrap();
        assert_eq!(
            field_plan.explain.as_ref().unwrap().plan_type,
            PlanType::MinMaxIndex,
        );

        let SelectItem::Aggregate { input, .. } = &mut item else {
            panic!("field aggregate builder must return Aggregate");
        };
        *input = Some(val::mul(colf(&*scope, "v"), val::lit(-2)));
        let expression_query = q("rows", &scope).select([item.clone()]).build().unwrap();
        let result = table.read(&expression_query, &ctx).await.unwrap();
        assert_eq!(result.records.len(), 1);
        assert_eq!(slot_i64(&result.records[0], 0), Some(expression_extreme));
        let expression_explain = q("rows", &scope).select([item]).explain().build().unwrap();
        let explained = table.read(&expression_explain, &ctx).await.unwrap();
        assert!(explained.records.is_empty());
        let plan = explained.explain.as_ref().unwrap();
        assert_eq!(plan.plan_type, PlanType::FullScan);
        assert!(plan.index_used.is_none());
    }
}

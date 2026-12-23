//! Factory arguments are execution constants, never aggregate row inputs.

use std::rc::Rc;
use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::val::{self, NavStepInput};
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::{select, Query};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{FieldId, OpSlot, OutputSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::batch::{execute_batch_unchecked, BatchResolver, TableResolver};
use crate::query::filter::{FilterContext, FilterValue};
use crate::query::TableRef;
use crate::table::TableManager;

async fn rows_scope(table: &TableManager, fields: &[&str]) -> Rc<LocalFieldDictionary> {
    let interner = table.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = fields
        .iter()
        .map(|name| {
            (
                *name,
                FieldId::new(
                    interner
                        .get_ind(name)
                        .unwrap_or_else(|| panic!("field {name:?} not interned for test query"))
                        .id(),
                )
                .expect("nonzero field id"),
            )
        })
        .collect();
    Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

struct Resolver(TableManager, u64);

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table: &TableRef) -> DbResult<TableManager> {
        assert_eq!(table.table, "rows");
        Ok(self.0.clone())
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _: &str) -> DbResult<crate::tx::RepoCore> {
        // Latest unchecked, nontransactional reads do not require a repo.
        Err(DbError::NotFound("standalone fixture".into()))
    }
}

async fn setup() -> Resolver {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    mvcc.set_retention(Retention::keep_history()).unwrap();
    let table = TableManager::create("rows".into(), data, info)
        .await
        .unwrap()
        .with_mvcc_store(Arc::clone(&mvcc))
        .with_changefeed(gate);
    let mut version = 0;
    let interner = table.interner().get().await.unwrap();
    for (v, text) in [(10, "a"), (30, "b")] {
        let mut row = new_map();
        for (name, value) in [
            ("v", InnerValue::Int(v)),
            ("g", InnerValue::Int(1)),
            ("p", InnerValue::F64(0.5)),
            ("sep", InnerValue::Str("|".into())),
            ("text", InnerValue::Str(text.into())),
        ] {
            row.insert(interner.touch_ind(name).unwrap().into_key(), value);
        }
        table.interner().persist().await.unwrap();
        let id = table.insert(&InnerValue::Map(row)).await.unwrap();
        version = version.max(mvcc.version_of(id.as_bytes()));
    }
    Resolver(table, version)
}

fn aggregate(
    scope: &Rc<LocalFieldDictionary>,
    grouped: bool,
    p: FilterValue,
    sep: FilterValue,
) -> Query {
    let query = Query::from("rows")
        .with_scope(Rc::clone(scope) as Rc<dyn FieldResolver>)
        .select([
            select::agg_fn_with_args(scope.as_ref(), "percentile", "v", 0, [p]).unwrap(),
            select::agg_fn_with_args(scope.as_ref(), "string_agg", "text", 1, [sep]).unwrap(),
        ]);
    if grouped {
        query.group_by("g")
    } else {
        query
    }
}

fn assert_values(row: &QueryRecord, pct: i64, separator: &str) {
    let QueryRecord::Projection(values, _) = row else {
        panic!("slot-keyed Projection expected, got {row:?}")
    };
    assert_eq!(
        values.get(&OutputSlot(0)),
        Some(&DVal::Int(pct)),
        "percentile_v at OutputSlot(0)"
    );
    // Storage traversal order is not a string_agg ordering guarantee.
    let DVal::String(joined) = values
        .get(&OutputSlot(1))
        .expect("string_agg_text at OutputSlot(1)")
    else {
        panic!("expected string at OutputSlot(1)")
    };
    let mut parts: Vec<_> = joined.split(separator).collect();
    parts.sort_unstable();
    assert_eq!(parts, ["a", "b"]);
}

/// Red before this fix: QueryRef factory arguments are rejected as nonliteral.
#[tokio::test]
async fn aggregate_batch_query_refs_grouped_and_ungrouped() {
    let resolver = setup().await;
    resolver.0.create_index("g_idx", &["g"]).await.unwrap();
    resolver
        .0
        .create_sorted_index("v_idx", &["v"])
        .await
        .unwrap();
    let scope = rows_scope(&resolver.0, &["v", "g", "p", "sep", "text"]).await;
    for grouped in [false, true] {
        for mode in 0..4 {
            let mut consumer = aggregate(
                &scope,
                grouped,
                val::qref(
                    0,
                    scope.as_ref(),
                    [NavStepInput::Index(0), NavStepInput::Output(0)],
                )
                .unwrap(),
                val::qref(
                    0,
                    scope.as_ref(),
                    [NavStepInput::Index(0), NavStepInput::Output(1)],
                )
                .unwrap(),
            );
            if mode == 1 {
                consumer = consumer.where_eq("g", 1);
            } else if mode == 2 {
                consumer = consumer.where_between("v", 0, 40);
            } else if mode == 3 {
                consumer = consumer.as_of_version(resolver.1);
            }
            let mut batch = Batch::new();
            batch
                .try_query(
                    "q1",
                    Query::from("rows")
                        .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
                        .select(["p", "sep"])
                        .limit(1),
                )
                .unwrap();
            batch.try_query("q2", consumer).unwrap();
            let response = execute_batch_unchecked(
                &batch.build(),
                &resolver,
                None,
                None,
                Actor::System,
                "test",
            )
            .await
            .unwrap();
            let result = &response.results[&OpSlot(1)];
            assert_eq!(result.records.len(), 1);
            assert_values(&result.records[0], 10, "|");
            if mode == 1 {
                assert_eq!(
                    result.stats.as_ref().unwrap().index_used.as_deref(),
                    Some("g_idx"),
                );
            } else if mode == 2 {
                assert!(result
                    .stats
                    .as_ref()
                    .unwrap()
                    .index_used
                    .as_ref()
                    .unwrap()
                    .starts_with("sorted_idx_"));
            } else if mode == 3 {
                assert_eq!(
                    result.stats.as_ref().unwrap().index_used.as_deref(),
                    Some("temporal_asof"),
                );
            }
        }
    }
}

/// Red before this fix: Param is rejected; sticky bindings would return 10 twice.
#[tokio::test]
async fn aggregate_foreach_factory_params_change_per_iteration() {
    let resolver = setup().await;
    let scope = rows_scope(&resolver.0, &["v", "g", "p", "sep", "text"]).await;
    for grouped in [false, true] {
        let mut body = Batch::new();
        body.try_query(
            "q2",
            aggregate(
                &scope,
                grouped,
                val::add(val::param(0), val::lit(0)),
                val::lit("|"),
            ),
        )
        .unwrap();
        let mut outer = Batch::new();
        outer.for_each("loop", vec![val::lit(0), val::lit(1)], 0, body.build());
        let response =
            execute_batch_unchecked(&outer.build(), &resolver, None, None, Actor::System, "test")
                .await
                .unwrap();
        let Some(QueryResultValue::Loop(iterations)) = response.results[&OpSlot(0)].value.as_ref()
        else {
            panic!("expected iterations")
        };
        assert_eq!(iterations.len(), 2);
        for (iteration, pct) in iterations.iter().zip([10, 30]) {
            let result = iteration.get(&OpSlot(0)).expect("body q2 result at slot 0");
            assert_eq!(result.records.len(), 1);
            assert_values(&result.records[0], pct, "|");
        }

        let mut body = Batch::new();
        body.try_query(
            "q2",
            aggregate(&scope, grouped, val::lit(0.5), val::param(0)),
        )
        .unwrap();
        let mut outer = Batch::new();
        outer.for_each("loop", vec![val::lit("|"), val::lit(";")], 0, body.build());
        let response =
            execute_batch_unchecked(&outer.build(), &resolver, None, None, Actor::System, "test")
                .await
                .unwrap();
        let Some(QueryResultValue::Loop(iterations)) = response.results[&OpSlot(0)].value.as_ref()
        else {
            panic!("expected iterations")
        };
        assert_eq!(iterations.len(), 2);
        for (iteration, separator) in iterations.iter().zip(["|", ";"]) {
            let result = iteration.get(&OpSlot(0)).expect("body q2 result at slot 0");
            assert_eq!(result.records.len(), 1);
            assert_values(&result.records[0], 10, separator);
        }
    }
}

/// Direct read asserts the typed DbError; batch currently erases its code.
#[tokio::test]
async fn aggregate_factory_errors_are_typed_even_without_rows() {
    let resolver = setup().await;
    let scope = rows_scope(&resolver.0, &["v", "g", "p", "sep", "text"]).await;
    let interner = resolver.0.interner().get().await.unwrap();
    let refs = new_map();
    let mut params = new_map();
    params.insert(0, QueryValue::Str("bad".into()));
    params.insert(1, QueryValue::F64(2.0));
    let ctx = FilterContext::new(interner, &refs).with_params(&params);
    for grouped in [false, true] {
        for (arg, expected) in [
            (val::param(99), "agg_param_unresolved"),
            (
                val::qref(
                    99,
                    scope.as_ref(),
                    [NavStepInput::Index(0), NavStepInput::Output(0)],
                )
                .unwrap(),
                "agg_param_unresolved",
            ),
            (val::param(0), "type_mismatch"),
            (val::param(1), "out_of_range"),
            (
                val::add(val::col(scope.as_ref(), "v").unwrap(), val::lit(0)),
                "agg_param_must_be_literal",
            ),
            (
                val::add(val::param(99), val::lit(0)),
                "agg_param_unresolved",
            ),
            (val::lit(f64::NAN), "out_of_range"),
            (val::lit(f64::INFINITY), "out_of_range"),
            (
                val::col(scope.as_ref(), "v").unwrap(),
                "agg_param_must_be_literal",
            ),
        ] {
            let query = aggregate(&scope, grouped, arg, val::lit("|"))
                .where_eq("v", -1)
                .build()
                .unwrap();
            let error = resolver.0.read(&query, &ctx).await.unwrap_err();
            assert!(
                matches!(&error, DbError::Validation(code) if code == expected),
                "{error:?}",
            );
        }
        let query = Query::from("rows")
            .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
            .select([select::agg_fn_with_args(
                scope.as_ref(),
                "percentile",
                "v",
                0,
                [val::lit(0.5), val::lit(1)],
            )
            .unwrap()])
            .build()
            .unwrap();
        let error = resolver.0.read(&query, &ctx).await.unwrap_err();
        assert!(
            matches!(&error, DbError::Validation(code) if code == "agg_param_arity"),
            "{error:?}",
        );
        let query = aggregate(&scope, grouped, val::lit(0.5), val::param(1))
            .build()
            .unwrap();
        let error = resolver.0.read(&query, &ctx).await.unwrap_err();
        assert!(
            matches!(&error, DbError::Validation(code) if code == "type_mismatch"),
            "{error:?}",
        );
    }
}

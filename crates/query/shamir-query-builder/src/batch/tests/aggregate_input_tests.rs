use shamir_query_types::batch::planner::BatchPlanner;
use shamir_query_types::batch::{BatchError, BatchLimits, EdgeKind};
use shamir_query_types::read::{FieldId, OpSlot};

use crate::batch::{Batch, BuildError};
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;
use crate::select;
use crate::val::{col, lit, mul, param, qref};
use std::rc::Rc;

// ── dictionary scope ────────────────────────────────────────────────

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn colv(name: &str) -> shamir_query_types::filter::FilterValue {
    col(scope().as_ref(), name).expect("field resolved")
}

/// Op-slot reference with a `[0].<field>` navigation tail (slot 2 = the
/// third-declared entry "q1", mirroring the old `qref("q1", "[0].m")` scenario).
fn qref_row0_field(field: &str) -> shamir_query_types::filter::FilterValue {
    qref(
        2,
        scope().as_ref(),
        [
            crate::val::NavStepInput::Index(0),
            crate::val::NavStepInput::Key(field.to_string()),
        ],
    )
    .expect("field resolved")
}

/// A fresh query bound to the test dictionary scope.
fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

#[test]
fn planner_orders_expression_inputs_after_referenced_query() {
    let mut batch = Batch::new();
    // Insert consumers first: insertion order alone must not satisfy the oracle.
    // "q1" is declared third, so its numeric slot is 1.
    batch
        .try_query(
            "total",
            q("values").select([select::sum_of(mul(colv("v"), qref_row0_field("m")), 0)]),
        )
        .unwrap();
    batch
        .try_query(
            "percentile",
            q("values").select([select::agg_fn_with_args_of(
                "percentile",
                mul(colv("v"), qref_row0_field("m")),
                1,
                [lit(0.5)],
            )]),
        )
        .unwrap();
    batch.try_query("q1", q("multipliers")).unwrap();
    let request = batch.try_build().unwrap();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();
    assert_eq!(
        plan.stages,
        vec![vec![OpSlot(2)], vec![OpSlot(0), OpSlot(1)],],
    );
    for slot in [OpSlot(0), OpSlot(1)] {
        assert_eq!(
            plan.dependencies[&slot].iter().copied().collect::<Vec<_>>(),
            vec![OpSlot(2)],
        );
        assert_eq!(plan.edge_provenance[&slot][&OpSlot(2)], EdgeKind::DataFlow);
    }
}

#[test]
fn builder_rejects_unknown_alias_inside_aggregate_input() {
    for item in [
        select::sum_of(mul(colv("v"), qref_row0_field("m")), 0),
        select::agg_fn_of("median", qref_row0_field("m"), 1),
    ] {
        let mut batch = Batch::new();
        batch
            .try_query("consumer", q("values").select([item]))
            .unwrap();
        match batch.try_build().unwrap_err() {
            BuildError::UnknownAlias {
                alias,
                referenced_by,
            } => {
                // The referenced slot 2 is out of range for a single-entry batch.
                assert_eq!(alias, "op slot 2");
                assert_eq!(referenced_by, "consumer");
            }
            other => panic!("expected UnknownAlias, got {other:?}"),
        }
    }
}

#[test]
fn planner_rejects_unknown_alias_without_builder_validation() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "consumer",
            q("values").select([select::avg_of(qref_row0_field("m"), 0)]),
        )
        .unwrap();
    // `build()` skips validation, so the out-of-range slot must be caught by
    // the planner instead.
    let request = batch.build();
    match BatchPlanner::plan(&request.queries, &BatchLimits::default()) {
        Err(BatchError::UnknownAlias { alias, .. }) => {
            assert_eq!(alias, OpSlot(2));
        }
        other => panic!("expected UnknownAlias from planner, got {other:?}"),
    }
}

#[test]
fn parameter_inputs_do_not_create_query_dependencies() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "mean",
            q("values").select([select::avg_of(mul(colv("price"), param(0)), 0)]),
        )
        .unwrap();
    let request = batch.try_build().unwrap();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();
    assert_eq!(plan.stages.len(), 1);
    assert!(
        plan.stages[0]
            .iter()
            .all(|s| plan.dependencies[s].is_empty()),
        "parameters must not create data-flow edges"
    );
}

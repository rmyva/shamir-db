//! Regression test for RV-QUERY-BUILDER-F3ED5A33: `Batch::try_build` must
//! accept a `sub_batch`/`for_each` entry whose INNER batch has internal
//! `$query` dependencies — outer dependency discovery for nested batches is
//! bind-only (`SubBatchOp::bind`) / over-only (`ForEachOp::over`), mirroring
//! the planner (`shamir-query-types` `ops/batch/plan/planner.rs`,
//! `extract_entry_deps`'s `BatchOp::Batch` / `BatchOp::ForEach` arms).

use std::rc::Rc;

use shamir_collections::{new_map, TMap};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId, IdPath, OpSlot};

use crate::batch::build_error::BuildError;
use crate::batch::Batch;
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;
use crate::val::{param, qref};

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

fn path(segments: &[&str]) -> IdPath {
    IdPath::new(segments.iter().map(|s| fid(s)).collect()).expect("nonempty path")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// A fresh query bound to the test dictionary scope.
fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

/// Op-slot reference with a single `Key` step resolved through the scope.
fn qref_key(slot: u64, field: &str) -> FilterValue {
    qref(
        slot,
        scope().as_ref(),
        [crate::val::NavStepInput::Key(field.to_string())],
    )
    .expect("field resolved")
}

// rv_query_builder_f3ed5a33_sub_batch_inner_internal_refs_accepted
#[test]
fn rv_query_builder_f3ed5a33_sub_batch_inner_internal_refs_accepted() {
    // Inner batch with an INTERNAL a→b dependency (both entries live only
    // inside the sub-batch; the outer batch has neither). Slot 1 of the
    // inner batch is the second-declared inner entry.
    let mut inner = Batch::new();
    inner.try_query("inner_a", q("products")).unwrap();
    inner
        .try_query("inner_b", q("orders").where_eq("pid", qref_key(1, "id")))
        .unwrap();

    let mut outer = Batch::new();
    outer.try_query("seed", q("users")).unwrap();
    outer.sub_batch("proc", inner.build(), new_map());

    // Old code serialized the whole `BatchOp::Batch` body and validated the
    // inner-internal refs against the OUTER slot set → false UnknownAlias.
    // The planner binds-only, so try_build must succeed.
    outer
        .try_build()
        .expect("inner-internal $query refs must not be validated against the outer slot set");
}

// rv_query_builder_f3ed5a33_for_each_inner_internal_refs_accepted
#[test]
fn rv_query_builder_f3ed5a33_for_each_inner_internal_refs_accepted() {
    let mut inner = Batch::new();
    inner.try_query("loop_a", q("products")).unwrap();
    inner
        .try_query("loop_b", q("orders").where_eq("pid", qref_key(1, "id")))
        .unwrap();

    let mut outer = Batch::new();
    let over: FilterValue = param(0);
    outer.for_each("loop", over, 0, inner.build());

    outer
        .try_build()
        .expect("for_each loop-body-internal $query refs must not reach the outer slot check");
}

// rv_query_builder_f3ed5a33_bind_outer_ref_still_validated
#[test]
fn rv_query_builder_f3ed5a33_bind_outer_ref_still_validated() {
    // A bind value IS a planner-counted outer-dependency position: a
    // reference to an unknown outer slot must still error.
    let mut bind: TMap<BindingSlot, FilterValue> = new_map();
    bind.insert(BindingSlot(0), qref_key(9, "id"));

    let mut outer = Batch::new();
    outer.sub_batch("proc", Batch::new().build(), bind);

    match outer.try_build() {
        Err(BuildError::UnknownAlias { alias, .. }) => assert_eq!(alias, "op slot 9"),
        other => panic!("expected UnknownAlias for bind ref to unknown slot, got {other:?}"),
    }
}

// rv_query_builder_f3ed5a33_batch_op_arm_is_typed_not_fallback
#[test]
fn rv_query_builder_f3ed5a33_batch_op_arm_is_typed_not_fallback() {
    // Guard the mechanism: a bind ref to a KNOWN outer slot keeps working
    // through the new typed arm (sanity that discovery still sees bind).
    let mut outer = Batch::new();
    let user = outer.try_query("user", q("users")).unwrap();
    let mut bind: TMap<BindingSlot, FilterValue> = new_map();
    bind.insert(
        BindingSlot(0),
        user.first()
            .field(
                scope().as_ref(),
                [crate::val::NavStepInput::Key("id".to_string())],
            )
            .expect("field resolved"),
    );

    let mut inner = Batch::new();
    inner.try_query("data", q("orders")).unwrap();
    outer.sub_batch("proc", inner.build(), bind);

    let built = outer.build();
    match &built.queries.get(&OpSlot(1)).expect("entry slot 1").op {
        BatchOp::Batch(_) => {}
        other => panic!("expected BatchOp::Batch, got {other:?}"),
    }
    outer
        .try_build()
        .expect("bind ref to a known outer slot must resolve through the typed arm");
}

// Silence the unused helper warning if `path` is only used implicitly.
const _: fn(&[&str]) -> IdPath = path;

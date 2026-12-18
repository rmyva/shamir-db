//! Test-side classification table of operand-capable snapshot edges.
//!
//! Each row names one snapshot edge `Owner.member` (variant edges as
//! `Owner.Variant.member`, tuple-variant members keep their positional
//! member name, e.g. `QueryRecord.Direct.0`) and its slot class. Rows cover
//! BOTH dynamic operand types: `QueryValue`-carrying slots and
//! `FilterValue`-carrying slots (filter grammar edges such as the `Filter`
//! variant values, `ForEachOp.over`, `SubBatchOp.bind`, `CallOp.params`,
//! `SelectItem` variant inputs/args, and the recursive `FilterValue.Array`
//! payload). No reachable member type mentions both types. Row keys
//! must match the edges derived from the shared snapshot by
//! [`super::operand_edges::derive_operand_edges`] — the completeness
//! checker in that module enforces it in both directions.

use std::collections::BTreeMap;
use std::sync::OnceLock;

/// How a marker-shaped map arriving at this slot is interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotClass {
    /// Marker-shaped data is DATA: the value stays an ordinary
    /// `QueryValue::Map` (request/response ids, returned record fields,
    /// result payloads, cursor key echoes, schema-constraint payloads). No
    /// runtime recognizer in this crate converts these slots into filter
    /// grammar.
    Literal,
    /// Marker-shaped data is GRAMMAR: the operand is routed
    /// through the existing `FilterValue` recognizers at runtime — the batch
    /// planner's marker path (`ops/batch/plan/planner.rs`, the
    /// `is_query_fn_cond_expr_marker` / `FilterValue::try_from_query_value_ref`
    /// step) and the engine's write resolver (`param_subst.rs`,
    /// `is_marker_map`) both decode marker maps as `FilterValue` variants.
    /// Every `FilterValue`-typed edge is Executable: a `FilterValue` slot IS
    /// filter grammar by construction.
    Executable,
}

/// The registry rows: the complete set of reachable operand-capable edges
/// of the admitted snapshot type graph, one class each (derived exactly by
/// the fixed-roots reachability closure in `operand_edges`).
const ROWS: &[(&str, SlotClass)] = &[
    // Literal slots — data, no in-crate recognizer application.
    ("BatchRequest.id", SlotClass::Literal),
    ("BatchResponse.id", SlotClass::Literal),
    ("InsertedRecord.fields", SlotClass::Literal),
    ("QueryResult.value", SlotClass::Literal),
    ("QueryRecord.Direct.0", SlotClass::Literal),
    ("Pagination.After.key", SlotClass::Literal),
    ("ConstraintsDto.one_of", SlotClass::Literal),
    // NOTE: `FieldRuleWire.one_of` is deliberately NOT a row: `FieldRuleWire`
    // is a decode-only helper with a non-empty `unreachable_reason` in the
    // shared snapshot — it is unreachable from the fixed roots, so its
    // members are not reachable dynamic operand edges (see
    // `operand_edges::derive_operand_edges`).
    ("CreateIndexOp.functional_args", SlotClass::Literal),
    // The seed-status lane's raw catalogue record (`catalogue_row.rs:100`):
    // `fields` is the record MAP as stored — marker-shaped data is DATA, and
    // `from_record` only validates the modelled protocol keys (an
    // unmodelled key refuses the row, it never routes a marker into the
    // filter recognizers) — Literal, like `InsertedRecord.fields`.
    ("SeedCatalogueLiveStatus.fields", SlotClass::Literal),
    // Executable slots — operands decoded as filter grammar. QueryValue
    // write slots first (same classes as before), then every reachable
    // FilterValue-typed edge.
    // The C2 write slots are explicit DVal extension contexts; do not expand
    // this into a classification of every reachable DVal graph edge.
    ("UpdateOp.set", SlotClass::Executable),
    ("SetOp.value", SlotClass::Executable),
    // FilterValue-typed edges — grammar by construction, all Executable.
    ("ConstraintsDto.default", SlotClass::Executable),
    ("CallOp.params", SlotClass::Executable),
    ("Cond.then", SlotClass::Executable),
    ("Cond.or_else", SlotClass::Executable),
    ("Filter.Eq.value", SlotClass::Executable),
    ("Filter.FieldEq.value", SlotClass::Executable),
    ("Filter.Ne.value", SlotClass::Executable),
    ("Filter.Gt.value", SlotClass::Executable),
    ("Filter.Gte.value", SlotClass::Executable),
    ("Filter.Lt.value", SlotClass::Executable),
    ("Filter.Lte.value", SlotClass::Executable),
    ("Filter.Between.from", SlotClass::Executable),
    ("Filter.Between.to", SlotClass::Executable),
    ("Filter.Contains.value", SlotClass::Executable),
    ("Filter.In.values", SlotClass::Executable),
    ("Filter.NotIn.values", SlotClass::Executable),
    ("Filter.ContainsAny.values", SlotClass::Executable),
    ("Filter.ContainsAll.values", SlotClass::Executable),
    ("Filter.ValueCompare.left", SlotClass::Executable),
    ("Filter.ValueCompare.right", SlotClass::Executable),
    ("Filter.Computed.value", SlotClass::Executable),
    ("Filter.Computed.expr_args", SlotClass::Executable),
    ("FilterExpr.args", SlotClass::Executable),
    ("FilterValue.Array.0", SlotClass::Executable),
    ("FnCall.Complex.args", SlotClass::Executable),
    ("ForEachOp.over", SlotClass::Executable),
    ("SelectItem.Aggregate.input", SlotClass::Executable),
    ("SelectItem.AggregateFn.input", SlotClass::Executable),
    ("SelectItem.AggregateFn.args", SlotClass::Executable),
    ("SelectItem.Function.args", SlotClass::Executable),
    ("SubBatchOp.bind", SlotClass::Executable),
];

/// The shared operand-slot registry, keyed by snapshot edge.
pub(super) fn operand_registry() -> &'static BTreeMap<String, SlotClass> {
    static REGISTRY: OnceLock<BTreeMap<String, SlotClass>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        ROWS.iter()
            .map(|(edge, class)| ((*edge).to_owned(), *class))
            .collect()
    })
}

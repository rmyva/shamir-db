//! Filter evaluation — compile Filter AST into an enum-dispatched tree.
//!
//! The compiled tree is a `FilterNode` enum (static dispatch via `match`)
//! rather than `Box<dyn FilterCallback>` (virtual call per node). Each
//! `matches()` call walks the tree with monomorphic compares; the
//! compiler can inline the dispatch arms.
//!
//! C6 (#80): the comparison layer is `QueryValue`-native (name-keyed).
//! Pre-resolved literals, the `InSet`/`ContainsAnySet`/`ContainsAllSet`
//! hash-sets, and every resolved operand are `QueryValue`. The only
//! `InnerValue` crossings that remain are the `RecordRef::materialize_at`
//! boundary (which still yields `InnerValue` today — narrowing that is a
//! LATER stage) and the index-crate `IndexExpr::eval` boundary; each is
//! converted **once** to `QueryValue` and never round-tripped back.

use std::cmp::Ordering;
use std::sync::{Arc, OnceLock};

use regex::Regex;
use shamir_collections::TSet;
use shamir_types::codecs::interned::inner_value_to_query_value;
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::{
    scalar_ref_cmp_qv, scalar_ref_numeric_eq, Kind, RecordRef, ScalarRef,
};
use shamir_types::types::numeric_key::numeric_eq_values;
use shamir_types::types::value::QueryValue;
use smallvec::SmallVec;

use crate::query::filter::evaluation::runtime::core::eval_context::FilterContext;
use crate::query::filter::evaluation::semantics::fts::{
    fts_word_matches, fts_word_matches_or, fts_word_matches_vec,
};
use crate::query::filter::evaluation::semantics::resolve::{
    compare_values, is_column_query_ref, resolve_filter_query, resolve_query_ref_column,
};
mod membership;
mod text_index;

use self::membership::{
    contains_all_set_match, set_contains_big_text, set_contains_coercing, set_contains_coercing_qv,
};

// Reexported instead of widening `membership` itself: the module stays
// private, callers go through `filter_node`.
pub(crate) use membership::dec_big_positions;
#[cfg(test)]
pub(crate) use membership::{exact_numeric_scans, reset_exact_numeric_scans};

use crate::query::filter::FilterValue;

type RefColumnSet = Option<(Arc<TSet<QueryValue>>, bool)>;

/// Compact field-path representation for `FilterNode` variants.
/// Inline up to 4 segments (typical: `"name"` → 1, `"address.city"` → 2);
/// spills to heap for deeper paths. Replaces a `Vec<u64>` per compiled
/// node — saves a heap alloc + dereference on every `matches()` walk.
///
/// F10: stores `InternerKey` directly (not raw `u64`) so each `matches()`
/// arm can pass `field_path` straight to `RecordRef` methods without
/// re-wrapping every segment per row. `InternerKey` is a `u64` newtype
/// (`pub struct InternerKey(u64)`), so `SmallVec<[InternerKey; 4]>` has
/// identical size/layout to the previous `SmallVec<[u64; 4]>`.
pub(in crate::query::filter) type CompactPath = SmallVec<[InternerKey; 4]>;

// ============================================================================
// CompareOp — comparison operator enum used by FilterNode and compile_filter.
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub enum CompareOp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}

// ============================================================================
// FilterNode — enum-dispatched compiled filter
// ============================================================================

/// Compiled filter tree node. One enum variant per filter shape;
/// `matches()` is a single `match` so the compiler can inline each
/// arm. Previously this was `Box<dyn FilterCallback>` per node —
/// every internal recursive call paid a virtual dispatch (vtable
/// indirect call + cache miss potential).
///
/// C6 (#80): all literal/pre-resolved operands and membership sets are
/// `QueryValue` (name-keyed). The hot comparison path never crosses to
/// `InnerValue`.
pub enum FilterNode {
    /// Always true. Produced when a clause cancels out (e.g.
    /// `NotIn` on a non-existent field).
    True,
    /// Always false. Produced when a field path cannot be interned.
    False,
    Compare {
        field_path: CompactPath,
        value: FilterValue,
        /// Pre-resolved at compile time when `value` is a literal (QueryValue).
        pre_resolved: Option<QueryValue>,
        op: CompareOp,
    },
    /// Value-vs-value comparison (`Filter::ValueCompare`) — no field path,
    /// no record dependency. BOTH `left` and `right` are resolved via
    /// `resolve_filter_query` at MATCH time (never compile time — unlike
    /// `Compare` above, this can't be constant-folded since `$query` refs
    /// resolve from `ctx.resolved_refs`, which varies per call). Meaningful
    /// in ANY filter-evaluation context; the primary motivating use is
    /// `when` guards, which have no record to compare a field against.
    ///
    /// ## Null / "nothing to compare" semantics (#667)
    ///
    /// `matches()` resolves `left`/`right` independently and then dispatches
    /// on `(Option<QueryValue>, Option<QueryValue>)`. Reading that dispatch
    /// together with [`compare_values`](crate::query::filter::evaluation::semantics::resolve::compare_values)
    /// (`resolve.rs:81`) yields **three distinct "nothing to compare"
    /// shapes**, only one of which behaves the way a reader might naively
    /// guess:
    ///
    /// 1. **Genuinely unresolvable operand** (either side) — `resolve_filter_query`
    ///    itself returns `None` (unbound `$query` alias, errored `$fn` call,
    ///    unbound `$param`, ...): an ABSENCE, not a value. Hits the outer
    ///    `(None, _) | (_, None)` arm — this does NOT distinguish
    ///    left-absent from right-absent from both-absent. Result: only `Ne`
    ///    is `true`; `Eq`/`Gt`/`Gte`/`Lt`/`Lte` are all `false`.
    /// 2. **Both operands resolve to the LITERAL value `null`** (e.g. both
    ///    sides are `FilterValue::Null`, or a `$query` ref whose target
    ///    field is genuinely `null`) — this is `Some(QueryValue::Null)` on
    ///    BOTH sides, so it reaches the inner `(Some(a), Some(b))` arm and
    ///    calls `compare_values(&Null, &Null)`, which deliberately returns
    ///    `Some(Ordering::Equal)`. Result: `Eq`/`Gte`/`Lte` are `true`;
    ///    `Ne`/`Gt`/`Lt` are `false` — the OPPOSITE of case 1. An explicit,
    ///    resolved `null` on both sides is treated as a genuinely
    ///    COMPARABLE, EQUAL value — closer to JS's `null === null` than to
    ///    SQL's three-valued `NULL = NULL` (which is `UNKNOWN`, not `TRUE`).
    /// 3. **One operand resolves to the literal value `null`, the other to
    ///    a non-null value of a different type** — both sides ARE
    ///    `Some(..)`, so this also reaches the inner arm, but
    ///    `compare_values(&Null, &Int(_))` (etc.) falls through to
    ///    `compare_values`'s `_ => None` catch-all (no same-type arm
    ///    matches). Result: only `Ne` is `true` — outwardly IDENTICAL to
    ///    case 1's boolean shape, but reached via a resolved type MISMATCH,
    ///    not an absent operand. Worth keeping distinct in the mental model:
    ///    a reader auditing `compare_values` alone needs to know this is
    ///    intentional, not an oversight.
    ///
    /// This 3-way distinction is intentional and covered by tests in
    /// `crates/engine/shamir-engine/src/query/filter/tests/eval_tests/value_compare_null_tests.rs`
    /// and `crates/engine/shamir-engine/src/query/batch/tests/executor_tests/when_skip_tests.rs`.
    /// It is NOT a bug — case 1 and case 3 happening to produce the same
    /// boolean outcome as each other, while case 2 produces the opposite,
    /// is the documented, adopted contract.
    ValueCompare {
        left: FilterValue,
        op: CompareOp,
        right: FilterValue,
    },
    And(Vec<FilterNode>),
    Or(Vec<FilterNode>),
    Not(Box<FilterNode>),
    IsNull {
        field_path: CompactPath,
    },
    IsNotNull {
        field_path: CompactPath,
    },
    In {
        field_path: CompactPath,
        values: Vec<FilterValue>,
        /// Parallel slice of pre-resolved literals (Null/Bool/Int/Float/String/Binary).
        /// `None` entries are non-literal variants (FieldRef/QueryRef/...) that
        /// still need per-record dynamic resolution via `resolve_filter_query`.
        /// Hoisting literal materialisation off the per-row path eliminates
        /// O(records × |list|) `String::clone` / `Vec::clone` allocations.
        pre_resolved: Vec<Option<QueryValue>>,
        /// Lazily pre-resolved column-query-ref membership sets, parallel to
        /// `values`. `Some((Arc<TSet<QueryValue>>, has_dec_big))` for column refs,
        /// built once on the first `matches()` call; `None` for other entries.
        /// `OnceLock` provides lock-free `Sync` interior mutability, and later
        /// rows reuse the cached sets without allocation.
        /// Mirrors how `InSet` carries its set inline.
        ///
        /// **Contention model**: filter evaluation is single-threaded per
        /// scan. `OnceLock::get_or_init` is infallible after the first call.
        ref_column_sets: OnceLock<Vec<RefColumnSet>>,
        negate: bool,
    },
    /// Fast-path for `$in`/`$nin` when ALL values are literals.
    /// Membership check is O(1) via `TSet<QueryValue>` (IndexSet + FxHasher)
    /// instead of the O(N) linear scan in `In`.
    InSet {
        field_path: CompactPath,
        values: TSet<QueryValue>,
        negate: bool,
        /// Precomputed at compile time: does `values` contain a `Dec`/`Big`
        /// member? Only then can an Int/F64 probe that missed the hashed
        /// probes still match via the exact-numeric linear fallback —
        /// with no Dec/Big member the fallback scan is provably useless
        /// (every Int/F64 member an Int/F64 probe could equal is already
        /// covered by the hashed same-type/cross-type probes).
        has_dec_big: bool,
    },
    Like {
        field_path: CompactPath,
        regex: Regex,
    },
    Regex {
        field_path: CompactPath,
        regex: Regex,
    },
    Contains {
        field_path: CompactPath,
        value: FilterValue,
        pre_resolved: Option<QueryValue>,
    },
    ContainsAny {
        field_path: CompactPath,
        values: Vec<FilterValue>,
    },
    /// Fast-path for `$contains_any` when ALL values are literals.
    /// Each element of the field array is checked via O(1) `TSet::contains`
    /// instead of the O(N×M) nested scan in `ContainsAny`.
    ContainsAnySet {
        field_path: CompactPath,
        values: TSet<QueryValue>,
        /// See `InSet::has_dec_big`.
        has_dec_big: bool,
    },
    ContainsAll {
        field_path: CompactPath,
        values: Vec<FilterValue>,
    },
    /// Fast-path for `$contains_all` when ALL values are literals.
    /// Counts how many set members appear in the field array; passes when
    /// the count equals `values.len()` — O(field_len) instead of O(N×M).
    ContainsAllSet {
        field_path: CompactPath,
        values: TSet<QueryValue>,
        /// Precomputed at compile time (#2724): positions of the `Dec`/`Big`
        /// members of `values`, so `contains_all_scan` does not rebuild them
        /// from all M requirements on every record.
        dec_big_positions: Vec<usize>,
    },
    Between {
        field_path: CompactPath,
        from: FilterValue,
        to: FilterValue,
        pre_from: Option<QueryValue>,
        pre_to: Option<QueryValue>,
    },
    Exists {
        field_path: CompactPath,
    },
    NotExists {
        field_path: CompactPath,
    },

    /// `fts` row by row. Words are compared literally unless
    /// [`FilterNode::use_text_indexes`] found an index on the field.
    FtsMatch {
        field_path: CompactPath,
        query: String,
        query_tokens: Vec<String>,
        mode_and: bool,
        indexed: Option<text_index::IndexedText>,
    },
    /// Computed expression comparison (for functional index fallback).
    ComputedCompare {
        expr: Box<crate::index2::expr::IndexExpr>,
        value: FilterValue,
        pre_resolved: Option<QueryValue>,
        op: CompareOp,
    },
    /// Output-slot comparison (HAVING). The slot value resolves from
    /// `ctx.slot_values` at MATCH time (it varies per group row); there is no
    /// field key, no record path, and no fake field id — the slot number is
    /// carried as its own type. Missing slot / unresolvable operand follow
    /// the same "absence" contract as `ValueCompare` above: only `Ne` is
    /// true.
    OutputCompare {
        slot: shamir_query_types::read::OutputSlot,
        value: FilterValue,
        /// Pre-resolved at compile time when `value` is a literal.
        pre_resolved: Option<QueryValue>,
        op: CompareOp,
    },
    /// Null check on an output slot. An absent slot counts as neither null
    /// nor non-null (fail-closed: both arms false for a missing slot).
    OutputIsNull {
        slot: shamir_query_types::read::OutputSlot,
        negated: bool,
    },
    /// Membership test against an output slot. Values are resolved per row
    /// via `resolve_filter_query` (they may be `$param`/`$query` refs). A
    /// missing slot follows `In`'s field-absent contract (`negate`).
    OutputIn {
        slot: shamir_query_types::read::OutputSlot,
        values: Vec<FilterValue>,
        negate: bool,
    },
}

impl FilterNode {
    pub fn matches(&self, record: &(impl RecordRef + ?Sized), ctx: &FilterContext) -> bool {
        match self {
            FilterNode::True => true,
            FilterNode::False => false,

            FilterNode::Compare {
                field_path,
                value,
                pre_resolved,
                op,
            } => {
                let field_val = record.scalar_at(field_path);
                let owned_rhs;
                let filter_val: Option<&QueryValue> = if let Some(pre) = pre_resolved {
                    Some(pre)
                } else {
                    owned_rhs = resolve_filter_query(value, record, ctx);
                    owned_rhs.as_ref()
                };

                // FG-6: `scalar_at` returns `None` in two structurally
                // different situations that must NOT be conflated:
                //  1. the field is genuinely ABSENT (or descends through a
                //     non-map) — `present_kind_at` also returns `None`.
                //  2. the field IS present but is a non-comparable-as-scalar
                //     leaf — `Dec`/`Big` in the tree and `Big(u64)` in the
                //     lens. Case 2 falls back to `materialize_at` (one owned leaf, off the common hot
                //     path — every ordinary Bool/Int/F64/Str/Bin field still
                //     resolves via the zero-copy `scalar_at` above) + a single
                //     `inner_value_to_query_value` conversion, mirroring the
                //     identical `FieldRef` resolution boundary in
                //     `resolve_filter_query` and the `AggAccum` Min/Max/Sum/Avg
                //     Dec/Big fallback in `aggregate.rs`.
                if field_val.is_none() && record.present_kind_at(field_path).is_some() {
                    let owned_field = record
                        .materialize_at(field_path)
                        .and_then(|iv| inner_value_to_query_value(&iv, ctx.interner).ok());
                    return match (owned_field.as_ref(), filter_val) {
                        (Some(a), Some(b)) => match op {
                            // Eq/Ne use the EXACT numeric predicate (S2/S3):
                            // incomparable → numeric_eq false → Ne true.
                            CompareOp::Eq => numeric_eq_values(a, b),
                            CompareOp::Ne => !numeric_eq_values(a, b),
                            CompareOp::Gt => compare_values(a, b) == Some(Ordering::Greater),
                            CompareOp::Gte => matches!(
                                compare_values(a, b),
                                Some(Ordering::Greater | Ordering::Equal)
                            ),
                            CompareOp::Lt => compare_values(a, b) == Some(Ordering::Less),
                            CompareOp::Lte => {
                                matches!(
                                    compare_values(a, b),
                                    Some(Ordering::Less | Ordering::Equal)
                                )
                            }
                        },
                        (None, _) | (_, None) => matches!(op, CompareOp::Ne),
                    };
                }

                match (field_val, filter_val) {
                    (Some(a), Some(b)) => match op {
                        // Eq/Ne use the EXACT numeric predicate (S2/S3); the
                        // lossy ordering helpers stay for Gt/Gte/Lt/Lte only.
                        // Incomparable → numeric_eq false → Ne true (unchanged).
                        CompareOp::Eq => scalar_ref_numeric_eq(a, b),
                        CompareOp::Ne => !scalar_ref_numeric_eq(a, b),
                        CompareOp::Gt => scalar_ref_cmp_qv(a, b) == Some(Ordering::Greater),
                        CompareOp::Gte => matches!(
                            scalar_ref_cmp_qv(a, b),
                            Some(Ordering::Greater | Ordering::Equal)
                        ),
                        CompareOp::Lt => scalar_ref_cmp_qv(a, b) == Some(Ordering::Less),
                        CompareOp::Lte => {
                            matches!(
                                scalar_ref_cmp_qv(a, b),
                                Some(Ordering::Less | Ordering::Equal)
                            )
                        }
                    },
                    (None, _) | (_, None) => matches!(op, CompareOp::Ne),
                }
            }

            FilterNode::ValueCompare { left, op, right } => {
                let lhs = resolve_filter_query(left, record, ctx);
                let rhs = resolve_filter_query(right, record, ctx);
                match (&lhs, &rhs) {
                    (Some(a), Some(b)) => match op {
                        // Eq/Ne: EXACT numeric equality (S2/S3); NaN is never
                        // equal, not even to itself.
                        CompareOp::Eq => numeric_eq_values(a, b),
                        CompareOp::Ne => !numeric_eq_values(a, b),
                        CompareOp::Gt => compare_values(a, b) == Some(Ordering::Greater),
                        CompareOp::Gte => matches!(
                            compare_values(a, b),
                            Some(Ordering::Greater | Ordering::Equal)
                        ),
                        CompareOp::Lt => compare_values(a, b) == Some(Ordering::Less),
                        CompareOp::Lte => {
                            matches!(compare_values(a, b), Some(Ordering::Less | Ordering::Equal))
                        }
                    },
                    (None, _) | (_, None) => matches!(op, CompareOp::Ne),
                }
            }

            FilterNode::And(children) => children.iter().all(|c| c.matches(record, ctx)),
            FilterNode::Or(children) => children.iter().any(|c| c.matches(record, ctx)),
            FilterNode::Not(inner) => !inner.matches(record, ctx),

            FilterNode::IsNull { field_path } => record.is_null_at(field_path),
            FilterNode::IsNotNull { field_path } => !record.is_null_at(field_path),

            FilterNode::InSet {
                field_path,
                values,
                negate,
                has_dec_big,
            } => {
                // F6: probe via the borrow-based `scalar_at` → `ScalarRef` (zero
                // clone for scalar fields, the common case) + `set_contains_coercing`
                // — the SAME `ScalarRef`-based coercing probe the sibling
                // `FilterNode::In`'s dynamic branch uses. Previously this arm
                // called `materialize_at` (an OWNED `InnerValue` clone of the
                // field — expensive for container fields) + `inner_value_to_query_value`
                // (a second conversion pass) + `set_contains_coercing_qv`.
                //
                // Semantics for a container field (Map/List/Set) match
                // `FilterNode::In` exactly: `scalar_at` returns `None`, so the
                // field is treated as ABSENT (`$in` → false, `$nin` → true).
                // A big integer is no borrowed scalar either, but a value.
                // The previous `materialize_at`-based form would have walked
                // INTO a container and converted it to a `QueryValue::Map/List/`
                // `Set` for an exact-match probe — but a literal `$in` set never
                // realistically contains an entire container, so the practical
                // outcome (no match) is unchanged; the documented contract is
                // now the consistent one shared with `In`. See
                // `inset_against_container_field_*` regression tests.
                let found = match record.scalar_at(field_path) {
                    // `*has_dec_big` gates the exact-numeric miss scan: with
                    // no Dec/Big member in the set, a missed Int/F64 probe
                    // cannot be rescued by the linear fallback, so skip it.
                    Some(v) => set_contains_coercing(values, v, *has_dec_big),
                    None => match exact_leaf(record, field_path, ctx) {
                        Some(exact) => values.iter().any(|m| numeric_eq_values(m, &exact)),
                        None => return *negate,
                    },
                };
                if *negate {
                    !found
                } else {
                    found
                }
            }

            FilterNode::In {
                field_path,
                values,
                pre_resolved,
                ref_column_sets,
                negate,
            } => {
                let field_val = record.scalar_at(field_path);
                let exact = match field_val {
                    Some(_) => None,
                    None => exact_leaf(record, field_path, ctx),
                };
                if field_val.is_none() && exact.is_none() {
                    return *negate;
                }
                let equals = |literal: &QueryValue| match (field_val, &exact) {
                    (Some(v), _) => scalar_ref_numeric_eq(v, literal),
                    (None, Some(e)) => numeric_eq_values(e, literal),
                    (None, None) => false,
                };

                // Pre-resolve each column set and its numeric-member flag
                // once per scan. Later rows reuse both without rescanning the
                // set to determine whether an exact numeric fallback applies.
                let col_sets = ref_column_sets.get_or_init(|| {
                    values
                        .iter()
                        .map(|fv| {
                            if is_column_query_ref(fv) {
                                if let FilterValue::QueryRef { reference } = fv {
                                    // Typed column reference: `NavStep::All`
                                    // fans out over the referenced result's
                                    // rows; the remaining steps apply per
                                    // row. No alias string, no path parsing.
                                    if let Some(qr) = ctx.resolved_refs.get(&reference.op) {
                                        let column = resolve_query_ref_column(
                                            qr,
                                            &reference.steps,
                                            ctx.ref_names(&reference.op),
                                        );
                                        let set: TSet<QueryValue> = column.into_iter().collect();
                                        let has_dec_big = set.iter().any(|value| {
                                            matches!(value, QueryValue::Dec(_) | QueryValue::Big(_))
                                        });
                                        return Some((Arc::new(set), has_dec_big));
                                    }
                                }
                            }
                            None
                        })
                        .collect()
                });

                // Walk literals and non-literals in the same order as `values`
                // to preserve any short-circuit semantics; `pre_resolved[i]` is
                // `Some` exactly when `values[i]` is a literal (no per-record
                // alloc), `None` otherwise (FieldRef / QueryRef / ... — fall
                // back to dynamic resolution).
                let mut found = false;
                for (i, fv) in values.iter().enumerate() {
                    if let Some(pre) = &pre_resolved[i] {
                        if equals(pre) {
                            found = true;
                            break;
                        }
                        continue;
                    }
                    if is_column_query_ref(fv) {
                        // O(1) coercing set probe — preserves the EXACT
                        // equality semantics of the old `scalar_ref_cmp_qv`
                        // linear scan (Int↔F64 cross-type coercion).
                        //
                        // `InSet`/`ContainsAnySet`/`ContainsAllSet` (all-
                        // literals fast-paths) now use the same coercion
                        // via `set_contains_coercing_qv` /
                        // `index_of_coercing_qv`, closing the gap this
                        // comment previously acknowledged as a known
                        // pre-existing difference.
                        if let Some((set, has_dec_big)) = &col_sets[i] {
                            let member = match field_val {
                                Some(v) => {
                                    set_contains_coercing(set, v, *has_dec_big)
                                        || (*has_dec_big
                                            && matches!(v, ScalarRef::Str(text)
                                                if set_contains_big_text(set, text)))
                                }
                                None => set.iter().any(equals),
                            };
                            if member {
                                found = true;
                                break;
                            }
                        }
                        continue;
                    }
                    if let Some(resolved) = resolve_filter_query(fv, record, ctx) {
                        if equals(&resolved) {
                            found = true;
                            break;
                        }
                    }
                }
                if *negate {
                    !found
                } else {
                    found
                }
            }

            FilterNode::Like { field_path, regex } | FilterNode::Regex { field_path, regex } => {
                match record.str_at(field_path) {
                    Some(s) => regex.is_match(s),
                    None => false,
                }
            }

            FilterNode::Contains {
                field_path,
                value,
                pre_resolved,
            } => {
                let owned_rhs;
                let filter_val: &QueryValue = if let Some(pre) = pre_resolved {
                    pre
                } else {
                    owned_rhs = match resolve_filter_query(value, record, ctx) {
                        Some(v) => v,
                        None => return false,
                    };
                    &owned_rhs
                };

                // F-21 group: fast path — the field is a bare string leaf
                // (the common `$contains` shape). Borrow via `str_at` (the
                // same zero-copy path `Like`/`Regex` already use) instead of
                // `materialize_at` (an owned `InnerValue` clone) +
                // `inner_value_to_query_value` (a second conversion pass).
                if let Some(s) = record.str_at(field_path) {
                    return match filter_val {
                        QueryValue::Str(sub) => s.contains(sub.as_str()),
                        _ => false,
                    };
                }

                // Slow path: only a List/Set CONTAINER can still match
                // (`$contains` on a container checks membership). Everything
                // else at this point — absent, Null, a non-string scalar,
                // Dec/Big — is a definite non-match, so skip the
                // materialize entirely rather than pay for it just to fall
                // through to `_ => false` below.
                if !matches!(record.present_kind_at(field_path), Some(Kind::Container)) {
                    return false;
                }
                let field_owned = match record.materialize_at(field_path) {
                    Some(v) => v,
                    None => return false,
                };
                let field_qv = match inner_value_to_query_value(&field_owned, ctx.interner) {
                    Ok(qv) => qv,
                    Err(_) => return false,
                };
                match &field_qv {
                    QueryValue::List(list) => {
                        list.iter().any(|item| numeric_eq_values(item, filter_val))
                    }
                    QueryValue::Set(set) => {
                        set.iter().any(|item| numeric_eq_values(item, filter_val))
                    }
                    _ => false,
                }
            }

            FilterNode::ContainsAny { field_path, values } => {
                let field_owned = match record.materialize_at(field_path) {
                    Some(v) => v,
                    None => return false,
                };
                let field_qv = match inner_value_to_query_value(&field_owned, ctx.interner) {
                    Ok(qv) => qv,
                    Err(_) => return false,
                };
                values.iter().any(|fv| {
                    let resolved = match resolve_filter_query(fv, record, ctx) {
                        Some(v) => v,
                        None => return false,
                    };
                    match &field_qv {
                        QueryValue::List(list) => {
                            list.iter().any(|item| numeric_eq_values(item, &resolved))
                        }
                        QueryValue::Set(set) => {
                            set.iter().any(|item| numeric_eq_values(item, &resolved))
                        }
                        _ => false,
                    }
                })
            }

            FilterNode::ContainsAnySet {
                field_path,
                values,
                has_dec_big,
            } => {
                let field_owned = match record.materialize_at(field_path) {
                    Some(v) => v,
                    None => return false,
                };
                let field_qv = match inner_value_to_query_value(&field_owned, ctx.interner) {
                    Ok(qv) => qv,
                    Err(_) => return false,
                };
                match &field_qv {
                    QueryValue::List(list) => list
                        .iter()
                        .any(|item| set_contains_coercing_qv(values, item, *has_dec_big)),
                    QueryValue::Set(set) => set
                        .iter()
                        .any(|item| set_contains_coercing_qv(values, item, *has_dec_big)),
                    _ => false,
                }
            }

            FilterNode::ContainsAll { field_path, values } => {
                let field_owned = match record.materialize_at(field_path) {
                    Some(v) => v,
                    None => return false,
                };
                let field_qv = match inner_value_to_query_value(&field_owned, ctx.interner) {
                    Ok(qv) => qv,
                    Err(_) => return false,
                };
                values.iter().all(|fv| {
                    let resolved = match resolve_filter_query(fv, record, ctx) {
                        Some(v) => v,
                        None => return false,
                    };
                    match &field_qv {
                        QueryValue::List(list) => {
                            list.iter().any(|item| numeric_eq_values(item, &resolved))
                        }
                        QueryValue::Set(set) => {
                            set.iter().any(|item| numeric_eq_values(item, &resolved))
                        }
                        _ => false,
                    }
                })
            }

            FilterNode::ContainsAllSet {
                field_path,
                values,
                dec_big_positions,
            } => {
                let field_owned = match record.materialize_at(field_path) {
                    Some(v) => v,
                    None => return false,
                };
                let field_qv = match inner_value_to_query_value(&field_owned, ctx.interner) {
                    Ok(qv) => qv,
                    Err(_) => return false,
                };
                // Pass only when EVERY required value is genuinely present in
                // the field's array/set. Counting raw element hits is wrong
                // here: a field like `["a", "a"]` would let two copies of one
                // required value numerically stand in for a second, absent
                // required value (the `$contains_all` slow path `ContainsAll`
                // already gets this right via per-value membership, so the two
                // must agree).
                //
                // F-21 group: `contains_all_set_match` tracks "found" required
                // values via an INDEX-based bitmask (see `contains_all_scan`)
                // instead of the old per-record `values.clone()` + swap_remove
                // — cloning re-allocated and re-copied every owned
                // `String`/`Vec<u8>` in the required-values set on EVERY row.
                contains_all_set_match(&field_qv, values, dec_big_positions)
            }

            FilterNode::Between {
                field_path,
                from,
                to,
                pre_from,
                pre_to,
            } => {
                let field_val = record.scalar_at(field_path);
                let exact = match field_val {
                    Some(_) => None,
                    None => exact_leaf(record, field_path, ctx),
                };
                if field_val.is_none() && exact.is_none() {
                    return false;
                }
                let owned_from;
                let from_val: &QueryValue = if let Some(pre) = pre_from {
                    pre
                } else {
                    owned_from = match resolve_filter_query(from, record, ctx) {
                        Some(v) => v,
                        None => return false,
                    };
                    &owned_from
                };
                let owned_to;
                let to_val: &QueryValue = if let Some(pre) = pre_to {
                    pre
                } else {
                    owned_to = match resolve_filter_query(to, record, ctx) {
                        Some(v) => v,
                        None => return false,
                    };
                    &owned_to
                };
                let order = |bound: &QueryValue| match (field_val, &exact) {
                    (Some(v), _) => scalar_ref_cmp_qv(v, bound),
                    (None, Some(e)) => compare_values(e, bound),
                    (None, None) => None,
                };
                matches!(order(from_val), Some(Ordering::Greater | Ordering::Equal))
                    && matches!(order(to_val), Some(Ordering::Less | Ordering::Equal))
            }

            FilterNode::Exists { field_path } => record.exists_at(field_path),
            FilterNode::NotExists { field_path } => !record.exists_at(field_path),

            FilterNode::FtsMatch {
                field_path,
                query_tokens,
                mode_and,
                indexed,
                ..
            } => {
                let text = match record.str_at(field_path) {
                    Some(s) => s,
                    None => return false,
                };
                if let Some(indexed) = indexed {
                    return indexed.matches(text, *mode_and);
                }
                if query_tokens.is_empty() {
                    // AND over empty set = true; OR over empty set = false.
                    return *mode_and;
                }
                // Invert the loop: iterate field words once and probe the
                // small (1..=N) pre-lowercased query-token slice. Saves a
                // full-string `to_lowercase` alloc + a `HashSet<&str>` build
                // per record. Semantics preserved bit-for-bit: full Unicode
                // lowercasing applied per word (matches whole-string
                // `to_lowercase` exactly under whitespace tokenisation).
                //
                // AND mode uses a bitmask over `query_tokens` (capped at 64
                // tokens — beyond that we fall back to a Vec<bool>).
                if *mode_and && query_tokens.len() <= 64 {
                    let target: u64 = if query_tokens.len() == 64 {
                        u64::MAX
                    } else {
                        (1u64 << query_tokens.len()) - 1
                    };
                    let mut seen: u64 = 0;
                    for word in text.split_whitespace() {
                        if fts_word_matches(word, query_tokens, &mut seen) && seen == target {
                            return true;
                        }
                    }
                    seen == target
                } else if *mode_and {
                    let mut seen = vec![false; query_tokens.len()];
                    let mut remaining = query_tokens.len();
                    for word in text.split_whitespace() {
                        if fts_word_matches_vec(word, query_tokens, &mut seen, &mut remaining)
                            && remaining == 0
                        {
                            return true;
                        }
                    }
                    remaining == 0
                } else {
                    // OR mode — early-return on first hit.
                    for word in text.split_whitespace() {
                        if fts_word_matches_or(word, query_tokens) {
                            return true;
                        }
                    }
                    false
                }
            }

            FilterNode::ComputedCompare {
                expr,
                value,
                pre_resolved,
                op,
            } => {
                // IndexExpr::eval_with_scalars returns InnerValue. Convert
                // once to QueryValue; the comparison itself is then
                // QueryValue-to-QueryValue. The ScalarResolver from ctx is
                // threaded so IndexExpr::Scalar variants (user-registered
                // trusted_pure scalars) resolve on the brute-force path too.
                let resolver = &ctx.scalars;
                let computed_iv = match expr.eval_with_scalars(record, Some(resolver)) {
                    Ok(v) => v,
                    Err(_) => return false,
                };
                let computed = match inner_value_to_query_value(&computed_iv, ctx.interner) {
                    Ok(qv) => qv,
                    Err(_) => return false,
                };
                let owned_rhs;
                let rhs: &QueryValue = if let Some(pre) = pre_resolved {
                    pre
                } else {
                    owned_rhs = resolve_filter_query(value, record, ctx);
                    match owned_rhs.as_ref() {
                        Some(v) => v,
                        None => return false,
                    }
                };
                match op {
                    CompareOp::Eq => numeric_eq_values(&computed, rhs),
                    CompareOp::Ne => !numeric_eq_values(&computed, rhs),
                    CompareOp::Gt => compare_values(&computed, rhs) == Some(Ordering::Greater),
                    CompareOp::Gte => matches!(
                        compare_values(&computed, rhs),
                        Some(Ordering::Greater | Ordering::Equal)
                    ),
                    CompareOp::Lt => compare_values(&computed, rhs) == Some(Ordering::Less),
                    CompareOp::Lte => matches!(
                        compare_values(&computed, rhs),
                        Some(Ordering::Less | Ordering::Equal)
                    ),
                }
            }

            FilterNode::OutputCompare {
                slot,
                value,
                pre_resolved,
                op,
            } => {
                let owned_rhs;
                let filter_val: Option<&QueryValue> = if let Some(pre) = pre_resolved {
                    Some(pre)
                } else {
                    owned_rhs = resolve_filter_query(value, record, ctx);
                    owned_rhs.as_ref()
                };
                let slot_val = ctx.slot_values.get(&slot.0);
                match (slot_val, filter_val) {
                    (Some(a), Some(b)) => match op {
                        // Same exact-numeric contract as `ValueCompare`.
                        CompareOp::Eq => numeric_eq_values(a, b),
                        CompareOp::Ne => !numeric_eq_values(a, b),
                        CompareOp::Gt => compare_values(a, b) == Some(Ordering::Greater),
                        CompareOp::Gte => matches!(
                            compare_values(a, b),
                            Some(Ordering::Greater | Ordering::Equal)
                        ),
                        CompareOp::Lt => compare_values(a, b) == Some(Ordering::Less),
                        CompareOp::Lte => {
                            matches!(compare_values(a, b), Some(Ordering::Less | Ordering::Equal))
                        }
                    },
                    // Absent slot / unresolvable operand: only `Ne` true.
                    (None, _) | (_, None) => matches!(op, CompareOp::Ne),
                }
            }

            FilterNode::OutputIsNull { slot, negated } => {
                let Some(slot_val) = ctx.slot_values.get(&slot.0) else {
                    // Fail closed: a missing slot is neither null nor non-null.
                    return false;
                };
                let is_null = matches!(slot_val, QueryValue::Null);
                is_null != *negated
            }

            FilterNode::OutputIn {
                slot,
                values,
                negate,
            } => {
                let Some(slot_val) = ctx.slot_values.get(&slot.0) else {
                    // Missing slot = field absent: `$in` false, `$nin` true.
                    return *negate;
                };
                let found = values.iter().any(|fv| {
                    resolve_filter_query(fv, record, ctx)
                        .is_some_and(|resolved| numeric_eq_values(slot_val, &resolved))
                });
                found != *negate
            }
        }
    }
}

/// The value of a present big-integer or decimal leaf, which no `ScalarRef`
/// carries; `None` when the field is absent or of another kind.
fn exact_leaf(
    record: &(impl RecordRef + ?Sized),
    path: &[InternerKey],
    ctx: &FilterContext,
) -> Option<QueryValue> {
    if record.present_kind_at(path) != Some(Kind::NonComparable) {
        return None;
    }
    let leaf = record.materialize_at(path)?;
    inner_value_to_query_value(&leaf, ctx.interner).ok()
}

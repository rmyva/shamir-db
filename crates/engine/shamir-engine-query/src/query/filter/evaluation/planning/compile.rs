use shamir_collections::TSet;

use crate::index2::expr::IndexExpr;
use crate::query::filter::evaluation::filter_node::{
    dec_big_positions as dec_big_members, CompactPath, CompareOp, FilterNode,
};
use crate::query::filter::evaluation::semantics::pattern_guard::{build_like_regex, build_regex};
use crate::query::filter::evaluation::semantics::resolve::{filter_value_to_query, id_path_keys};
use crate::query::filter::{Filter, FilterValue};
use regex::Regex;
use shamir_collections::TMap;
use shamir_query_types::filter::ValueCompareOp;
use shamir_query_types::read::{FieldTarget, IdPath, OutputSlot};
use shamir_types::core::interner::Interner;
use shamir_types::types::value::QueryValue;

/// Convert the DTO-level `ValueCompareOp` (defined in `shamir-query-types`,
/// which does not depend on `shamir-engine`) into the engine's `CompareOp`
/// used by the compiled `FilterNode` tree.
fn value_compare_op_to_compare_op(op: ValueCompareOp) -> CompareOp {
    match op {
        ValueCompareOp::Eq => CompareOp::Eq,
        ValueCompareOp::Ne => CompareOp::Ne,
        ValueCompareOp::Gt => CompareOp::Gt,
        ValueCompareOp::Gte => CompareOp::Gte,
        ValueCompareOp::Lt => CompareOp::Lt,
        ValueCompareOp::Lte => CompareOp::Lte,
    }
}

/// Compile a Filter AST into a tree of `FilterNode` (static dispatch).
///
/// This infallible adapter is for pre-validated filters. Invalid or over-cap
/// patterns fold the whole filter to `False` (match nothing); validate wire
/// input with `validate_executable_guards` before calling it. Compilation
/// errors propagate through `Not`, `And`, and `Or`, so negation cannot invert
/// this fail-closed result.
pub fn compile_filter(filter: &Filter, interner: &Interner) -> FilterNode {
    try_compile_filter(filter, interner).unwrap_or(FilterNode::False)
}

/// Compile using the overlay snapshot already captured in the read context.
///
/// This infallible adapter is for pre-validated filters. Invalid or over-cap
/// patterns fold the whole filter to `False` (match nothing); validate wire
/// input with `validate_executable_guards` before calling it. Compilation
/// errors propagate through `Not`, `And`, and `Or`, so negation cannot invert
/// this fail-closed result.
pub fn compile_filter_with_context(
    filter: &Filter,
    ctx: &crate::query::filter::FilterContext<'_>,
) -> FilterNode {
    try_compile_filter_with_context(filter, ctx).unwrap_or(FilterNode::False)
}

pub(crate) fn try_compile_filter_with_context(
    filter: &Filter,
    _ctx: &crate::query::filter::FilterContext<'_>,
) -> Result<FilterNode, String> {
    // Field paths are ID-native: compilation no longer consults the context
    // (no overlay, no interner). The signature is kept for call-site shape.
    try_compile_filter_inner(filter, &mut TMap::default())
}

pub fn try_compile_filter(filter: &Filter, _interner: &Interner) -> Result<FilterNode, String> {
    // Field paths are ID-native: the interner is no longer consulted during
    // compilation (kept in the signature for call-site compatibility).
    try_compile_filter_inner(filter, &mut TMap::default())
}

/// Programs built so far for one filter: equal patterns share one.
type Programs<'a> = TMap<(u8, &'a str), Regex>;

// Test oracle for the compile-once-per-query guarantee (#2599): counts
// every actual `try_compile_filter_inner` call on this thread. The
// `test-util` public wrappers below expose it to dependent crates' tests
// without widening these `pub(crate)` items (#2599: cross-crate
// once-per-query regressions, e.g. the numeric row conversion).
#[cfg(any(test, feature = "test-util"))]
thread_local! {
    static TEST_COND_COMPILES: std::sync::atomic::AtomicUsize =
        const { std::sync::atomic::AtomicUsize::new(0) };
}

/// Zero the compile oracle (call at the start of a regression test).
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn reset_test_cond_compiles() {
    TEST_COND_COMPILES.with(|count| count.store(0, std::sync::atomic::Ordering::Relaxed));
}

/// Compilations since the last reset (test oracle only).
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn test_cond_compiles() -> usize {
    TEST_COND_COMPILES.with(|count| count.load(std::sync::atomic::Ordering::Relaxed))
}

/// `test-util` wrapper: zero the compile oracle from a dependent crate's
/// tests (the oracle itself stays `pub(crate)`).
#[cfg(any(test, feature = "test-util"))]
pub fn reset_cond_compile_counter() {
    reset_test_cond_compiles();
}

/// `test-util` wrapper: compilations since the last reset, from a
/// dependent crate's tests.
#[cfg(any(test, feature = "test-util"))]
pub fn cond_compiles() -> usize {
    test_cond_compiles()
}

fn try_compile_filter_inner<'a>(
    filter: &'a Filter,
    programs: &mut Programs<'a>,
) -> Result<FilterNode, String> {
    #[cfg(any(test, feature = "test-util"))]
    TEST_COND_COMPILES.with(|count| count.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    match filter {
        Filter::And { filters } => Ok(FilterNode::And(
            filters
                .iter()
                .map(|f| try_compile_filter_inner(f, programs))
                .collect::<Result<Vec<_>, _>>()?,
        )),
        Filter::Or { filters } => Ok(FilterNode::Or(
            filters
                .iter()
                .map(|f| try_compile_filter_inner(f, programs))
                .collect::<Result<Vec<_>, _>>()?,
        )),
        Filter::Not { filter } => Ok(FilterNode::Not(Box::new(try_compile_filter_inner(
            filter, programs,
        )?))),
        Filter::Regex { field, pattern } => {
            let regex = match programs.get(&(0, pattern.as_str())) {
                Some(built) => built.clone(),
                None => {
                    let built = build_regex(pattern)?;
                    programs.insert((0, pattern.as_str()), built.clone());
                    built
                }
            };
            Ok(FilterNode::Regex {
                field_path: compile_source_keys(field)?,
                regex,
            })
        }
        Filter::Like { field, pattern } | Filter::ILike { field, pattern } => {
            let insensitive = matches!(filter, Filter::ILike { .. });
            let key = (1 + u8::from(insensitive), pattern.as_str());
            let regex = match programs.get(&key) {
                Some(built) => built.clone(),
                None => {
                    let built = build_like_regex(pattern, insensitive)?;
                    programs.insert(key, built.clone());
                    built
                }
            };
            Ok(FilterNode::Like {
                field_path: compile_source_keys(field)?,
                regex,
            })
        }
        _ => compile_non_pattern(filter),
    }
}

/// Resolve a leaf filter's `FieldTarget` to either record lens keys (`Source`)
/// or a request-local output slot (`Output`). Record identity is not
/// addressable as a filter field and fails closed — the error propagates
/// through `Not`/`And`/`Or`, so an invalid target can never be inverted into
/// a match-everything predicate.
fn compile_leaf_target(field: &FieldTarget) -> Result<LeafTarget, String> {
    match field {
        FieldTarget::Source(path) => Ok(LeafTarget::Source(id_path_keys(path))),
        FieldTarget::Output(slot) => Ok(LeafTarget::Output(*slot)),
        FieldTarget::RecordIdentity => {
            Err("record identity is not addressable as a filter field".to_string())
        }
    }
}

enum LeafTarget {
    Source(CompactPath),
    Output(OutputSlot),
}

/// Lens-key path for a strictly Source leaf; output-slot and record-identity
/// leaves refuse (they have no record path — never coerced to a field key).
fn compile_source_keys(field: &FieldTarget) -> Result<CompactPath, String> {
    match field {
        FieldTarget::Source(path) => Ok(id_path_keys(path)),
        FieldTarget::Output(_) => {
            Err("output-slot filter field has no record field path".to_string())
        }
        FieldTarget::RecordIdentity => {
            Err("record identity is not addressable as a filter field".to_string())
        }
    }
}

/// Compile the leaf (non-logical) `Filter` shapes.
///
/// Every unsupported / invalid leaf (unknown comparison operator, extra
/// `expr_args`, unbuildable `IndexExpr`) is a typed compile FAILURE — a
/// `Result::Err` that propagates through `try_compile_filter_inner`'s
/// `Not`/`And`/`Or` arms. Folding to `FilterNode::False` here instead would
/// let `NOT <invalid>` compile to `Not(False)` = match-everything; the
/// fail-closed boundary is the top-level adapters only.
fn compile_non_pattern(filter: &Filter) -> Result<FilterNode, String> {
    Ok(match filter {
        Filter::Eq { field, value } => compile_compare(field, value, CompareOp::Eq)?,
        Filter::Ne { field, value } => compile_compare(field, value, CompareOp::Ne)?,
        Filter::Gt { field, value } => compile_compare(field, value, CompareOp::Gt)?,
        Filter::Gte { field, value } => compile_compare(field, value, CompareOp::Gte)?,
        Filter::Lt { field, value } => compile_compare(field, value, CompareOp::Lt)?,
        Filter::Lte { field, value } => compile_compare(field, value, CompareOp::Lte)?,
        Filter::FieldEq { field, value } => compile_compare(field, value, CompareOp::Eq)?,
        // Value-vs-value comparison (#651 fix) — no field path to resolve,
        // so no compile-time folding: both sides are resolved at MATCH
        // time via `resolve_filter_query` (their `$query` refs vary per
        // call). See `FilterNode::ValueCompare::matches` for the eval.
        Filter::ValueCompare { left, cmp, right } => FilterNode::ValueCompare {
            left: left.clone(),
            op: value_compare_op_to_compare_op(*cmp),
            right: right.clone(),
        },
        // These are handled recursively by the checked compiler above.
        Filter::And { .. }
        | Filter::Or { .. }
        | Filter::Not { .. }
        | Filter::Like { .. }
        | Filter::ILike { .. }
        | Filter::Regex { .. } => unreachable!("handled by checked compiler"),
        // Field paths are ID-native and always resolvable: every arm below
        // builds its lens-key path directly from the published field ids.
        // `Output` slot leaves compile to the dedicated slot-resolving nodes
        // (operands read from `ctx.slot_values` — HAVING semantics); only the
        // operators those nodes can represent are admitted, everything else
        // fails closed.
        Filter::IsNull { field } => match compile_leaf_target(field)? {
            LeafTarget::Source(field_path) => FilterNode::IsNull { field_path },
            LeafTarget::Output(slot) => FilterNode::OutputIsNull {
                slot,
                negated: false,
            },
        },
        Filter::IsNotNull { field } => match compile_leaf_target(field)? {
            LeafTarget::Source(field_path) => FilterNode::IsNotNull { field_path },
            LeafTarget::Output(slot) => FilterNode::OutputIsNull {
                slot,
                negated: true,
            },
        },
        Filter::In { field, values } => match compile_leaf_target(field)? {
            LeafTarget::Source(field_path) => compile_in_node(field_path, values, false),
            LeafTarget::Output(slot) => compile_output_in_node(slot, values, false),
        },
        Filter::NotIn { field, values } => match compile_leaf_target(field)? {
            LeafTarget::Source(field_path) => compile_in_node(field_path, values, true),
            LeafTarget::Output(slot) => compile_output_in_node(slot, values, true),
        },
        Filter::Contains { field, value } => FilterNode::Contains {
            field_path: compile_source_keys(field)?,
            pre_resolved: filter_value_to_query(value),
            value: value.clone(),
        },
        Filter::ContainsAny { field, values } => match compile_leaf_target(field)? {
            LeafTarget::Source(field_path) => compile_contains_any_node(field_path, values),
            LeafTarget::Output(_) => {
                return Err(
                    "contains_any is not supported on output-slot filter fields".to_string()
                );
            }
        },
        Filter::ContainsAll { field, values } => match compile_leaf_target(field)? {
            LeafTarget::Source(field_path) => compile_contains_all_node(field_path, values),
            LeafTarget::Output(_) => {
                return Err(
                    "contains_all is not supported on output-slot filter fields".to_string()
                );
            }
        },
        Filter::Between { field, from, to } => FilterNode::Between {
            field_path: compile_source_keys(field)?,
            pre_from: filter_value_to_query(from),
            pre_to: filter_value_to_query(to),
            from: from.clone(),
            to: to.clone(),
        },
        Filter::Exists { field } => FilterNode::Exists {
            field_path: compile_source_keys(field)?,
        },
        Filter::NotExists { field } => FilterNode::NotExists {
            field_path: compile_source_keys(field)?,
        },
        // Vector similarity has no per-record form: only a vector index
        // answers it. A compile failure keeps it from matching any row, also
        // under NOT; callers refuse it by name (`row_form`).
        Filter::VectorSimilarity { .. } => {
            return Err("vector similarity has no per-row form".to_string());
        }

        // Row-by-row form; the table adds the index tokenizer.
        Filter::Fts {
            field, query, mode, ..
        } => FilterNode::FtsMatch {
            field_path: compile_source_keys(field)?,
            query: query.clone(),
            query_tokens: query.split_whitespace().map(|w| w.to_lowercase()).collect(),
            mode_and: mode != "or",
            indexed: None,
        },

        // Computed expression comparison.
        Filter::Computed {
            expr_op,
            field,
            cmp,
            value,
            expr_args,
        } => {
            let op = match cmp.as_str() {
                "eq" => CompareOp::Eq,
                "ne" => CompareOp::Ne,
                "gt" => CompareOp::Gt,
                "gte" => CompareOp::Gte,
                "lt" => CompareOp::Lt,
                "lte" => CompareOp::Lte,
                _ => {
                    return Err(format!(
                        "unsupported computed-expression comparison operator {:?}",
                        cmp
                    ));
                }
            };
            // Fail closed: `expr_args` are extra scalar-call arguments the
            // compiled `IndexExpr` cannot carry (it wraps only the field).
            // Silently discarding them would change the comparison's
            // meaning; a nonempty argument list refuses to compile.
            if expr_args.as_ref().is_some_and(|args| !args.is_empty()) {
                return Err(
                    "computed-expression comparison carries extra expr_args the compiled \
                     node cannot represent"
                        .to_string(),
                );
            }
            // Computed expressions index a record FIELD — output slots and
            // record identity have no field path and refuse (fail closed).
            let source_path: &IdPath = match field {
                FieldTarget::Source(path) => path,
                FieldTarget::Output(_) => {
                    return Err(
                        "computed-expression comparison is not supported on output-slot \
                         filter fields"
                            .to_string(),
                    );
                }
                FieldTarget::RecordIdentity => {
                    return Err("record identity is not addressable as a filter field".to_string());
                }
            };
            match build_index_expr(expr_op, source_path) {
                Some(expr) => FilterNode::ComputedCompare {
                    expr: Box::new(expr),
                    pre_resolved: filter_value_to_query(value),
                    value: value.clone(),
                    op,
                },
                None => {
                    return Err(format!(
                        "computed-expression operator {:?} has no compilable index expression",
                        expr_op
                    ));
                }
            }
        }
    })
}

fn build_index_expr(
    expr_op: &str,
    field: &shamir_query_types::read::IdPath,
) -> Option<crate::index2::expr::IndexExpr> {
    // Numeric path: the published field ids ARE the index path.
    let path: Vec<u64> = field.segments().iter().map(|id| id.get()).collect();
    let base = IndexExpr::Field(path);
    Some(match expr_op {
        "lower" => IndexExpr::Lower(Box::new(base)),
        "upper" => IndexExpr::Upper(Box::new(base)),
        "trim" => IndexExpr::Trim(Box::new(base)),
        "length" => IndexExpr::Length(Box::new(base)),
        "field" => base,
        // Unknown ops are treated as user-registered scalar names. The
        // brute-force eval path resolves the name via the ScalarResolver
        // at match time; the index path validates `.trusted_pure()` at
        // creation time. If the name doesn't resolve, the eval returns
        // an error → the comparison yields false (no match).
        user_scalar => IndexExpr::Scalar {
            name: user_scalar.to_string(),
            inner: Box::new(base),
        },
    })
}

/// Build an output-slot `$in` / `$nin` node. Literals are hoisted and
/// `All` column references reuse a lazy set just like source-field `In`.
fn compile_output_in_node(
    slot: shamir_query_types::read::OutputSlot,
    values: &[FilterValue],
    negate: bool,
) -> FilterNode {
    FilterNode::OutputIn {
        slot,
        values: values.to_vec(),
        pre_resolved: values.iter().map(filter_value_to_query).collect(),
        ref_column_sets: std::sync::OnceLock::new(),
        negate,
    }
}

/// Build a compiled `$in` / `$nin` node.
///
/// If ALL `values` are literals (Null/Bool/Int/Float/String/Binary) we
/// materialise them once into a `TSet<InnerValue>` and emit `FilterNode::InSet`
/// for O(1) membership checks at eval time. If any value is a non-literal
/// (FieldRef, QueryRef, Fn, Param, …) we fall back to `FilterNode::In` with
/// the pre-resolved parallel slice — the same behaviour as before this
/// optimisation.
fn compile_in_node(path: CompactPath, values: &[FilterValue], negate: bool) -> FilterNode {
    // Attempt to resolve every value to a literal.
    let resolved: Vec<Option<QueryValue>> = values.iter().map(filter_value_to_query).collect();

    if resolved.iter().all(Option::is_some) {
        // Fast path: all literals → HashSet.
        let set: TSet<QueryValue> = resolved.into_iter().flatten().collect();
        // Prepartition Dec and Big independently: text/Dec needs exact decimal
        // parsing, while Int/F64 exact fallback can use either numeric type.
        let has_dec = set.iter().any(|v| matches!(v, QueryValue::Dec(_)));
        let has_big = set.iter().any(|v| matches!(v, QueryValue::Big(_)));
        FilterNode::InSet {
            field_path: path,
            values: set,
            negate,
            has_dec,
            has_big,
        }
    } else {
        // Fallback: mixed literals + dynamic values → linear scan.
        FilterNode::In {
            field_path: path,
            values: values.to_vec(),
            pre_resolved: resolved,
            ref_column_sets: std::sync::OnceLock::new(),
            negate,
        }
    }
}

/// Build a compiled `$contains_any` node.
///
/// When ALL `values` are literals, materialise them into a `TSet<InnerValue>`
/// and emit `FilterNode::ContainsAnySet` for O(1) per-element membership checks
/// instead of the O(N×M) nested scan in `ContainsAny`.
fn compile_contains_any_node(path: CompactPath, values: &[FilterValue]) -> FilterNode {
    let resolved: Vec<Option<QueryValue>> = values.iter().map(filter_value_to_query).collect();
    if resolved.iter().all(Option::is_some) {
        let set: TSet<QueryValue> = resolved.into_iter().flatten().collect();
        // Prepartition once (#2724) — see `compile_in_node`.
        let has_dec = set.iter().any(|value| matches!(value, QueryValue::Dec(_)));
        let has_big = set.iter().any(|value| matches!(value, QueryValue::Big(_)));
        FilterNode::ContainsAnySet {
            field_path: path,
            values: set,
            has_dec,
            has_big,
        }
    } else {
        FilterNode::ContainsAny {
            field_path: path,
            values: values.to_vec(),
            pre_resolved: resolved,
            ref_column_sets: std::sync::OnceLock::new(),
        }
    }
}

/// Build a compiled `$contains_all` node.
///
/// When ALL `values` are literals, materialise them into a `TSet<InnerValue>`
/// and emit `FilterNode::ContainsAllSet` for O(field_len) counting instead of
/// the O(N×M) nested scan in `ContainsAll`.
fn compile_contains_all_node(path: CompactPath, values: &[FilterValue]) -> FilterNode {
    let resolved: Vec<Option<QueryValue>> = values.iter().map(filter_value_to_query).collect();
    if resolved.iter().all(Option::is_some) {
        let set: TSet<QueryValue> = resolved.into_iter().flatten().collect();
        // Prepartition once (#2724): hoist Dec/Big positions out of each row.
        let dec_big_positions = dec_big_members(&set);
        FilterNode::ContainsAllSet {
            field_path: path,
            values: set,
            dec_big_positions,
        }
    } else {
        FilterNode::ContainsAll {
            field_path: path,
            values: values.to_vec(),
            pre_resolved: resolved,
            ref_column_sets: std::sync::OnceLock::new(),
        }
    }
}

fn compile_compare(
    field: &FieldTarget,
    value: &FilterValue,
    op: CompareOp,
) -> Result<FilterNode, String> {
    Ok(match compile_leaf_target(field)? {
        LeafTarget::Source(field_path) => FilterNode::Compare {
            field_path,
            pre_resolved: filter_value_to_query(value),
            value: value.clone(),
            op,
        },
        LeafTarget::Output(slot) => FilterNode::OutputCompare {
            slot,
            pre_resolved: filter_value_to_query(value),
            value: value.clone(),
            op,
        },
    })
}

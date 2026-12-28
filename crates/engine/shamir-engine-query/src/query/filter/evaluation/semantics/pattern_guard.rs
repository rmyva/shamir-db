//! Pattern-length cap and pattern-validity guard for `Regex`/`Like`/`ILike`
//! filter nodes.
//!
//! Two defects this closes:
//!
//! 1. **Unbounded pattern length.** `compile_filter`'s `Regex`/`Like`/
//!    `ILike` arms (`compile.rs`) hand the pattern straight to
//!    `Regex::new`/LIKE conversion with no length cap — a
//!    pathologically long pattern can build an expensive regex program
//!    (compile-time and/or matching-time blowup), a query-reachable DoS
//!    surface.
//! 2. **Invalid pattern silently folds to `False`.** `compile_filter`'s
//!    fallback for an unparseable `Regex`/`Like`/`ILike` pattern is
//!    `FilterNode::False` — combined with a `NOT` wrapper (common in
//!    generated queries), `DELETE ... WHERE NOT (regex-with-a-typo)`
//!    compiles to effectively `True` and deletes every row with **no error
//!    surfaced to the caller**. This module validates every pattern
//!    up front, at batch-validate time, so an invalid pattern is a hard,
//!    coded `BatchError` instead of a silent full-table match.
//!
//! Both checks run over the FULL `Filter`/`FilterValue` tree (mirroring
//! `shamir_query_types::filter::check_filter_depth`'s traversal shape),
//! since a `Like`/`Regex` node can be nested inside a `$cond`'s embedded
//! `condition: Filter`.

use regex::{Regex, RegexBuilder};
use shamir_collections::{TMap, TSet};

use crate::query::filter::{Filter, FilterValue};

/// Build a regex after enforcing the shared pattern-size cap.
pub(crate) fn build_regex(pattern: &str) -> Result<Regex, String> {
    // #2727: reuse the program a prior validation built, before counting a
    // builder invocation.
    if let Some(built) = cached_pattern_program(PatternKind::Regex, pattern) {
        return Ok(built);
    }
    #[cfg(test)]
    TEST_PATTERN_BUILDS.with(|count| count.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    if pattern.len() > MAX_FILTER_PATTERN_LENGTH {
        return Err(format!(
            "regex pattern length {} exceeds the {} byte cap",
            pattern.len(),
            MAX_FILTER_PATTERN_LENGTH
        ));
    }
    RegexBuilder::new(pattern)
        .size_limit(10 * 1024 * 1024)
        .build()
        .map_err(|e| format!("invalid regex pattern: {e}"))
}

/// Build a LIKE/ILIKE regex after enforcing the shared pattern-size cap.
pub(crate) fn build_like_regex(pattern: &str, case_insensitive: bool) -> Result<Regex, String> {
    let kind = if case_insensitive {
        PatternKind::ILike
    } else {
        PatternKind::Like
    };
    if let Some(built) = cached_pattern_program(kind, pattern) {
        return Ok(built);
    }
    #[cfg(test)]
    TEST_PATTERN_BUILDS.with(|count| count.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    if pattern.len() > MAX_FILTER_PATTERN_LENGTH {
        return Err(format!(
            "LIKE/ILIKE pattern length {} exceeds the {} byte cap",
            pattern.len(),
            MAX_FILTER_PATTERN_LENGTH
        ));
    }
    let mut regex_str = String::with_capacity(pattern.len() + 4);
    if case_insensitive {
        regex_str.push_str("(?i)");
    }
    regex_str.push('^');
    for ch in pattern.chars() {
        match ch {
            '%' => regex_str.push_str(".*"),
            '_' => regex_str.push('.'),
            '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '\\' | '|' | '^' | '$' => {
                regex_str.push('\\');
                regex_str.push(ch);
            }
            _ => regex_str.push(ch),
        }
    }
    regex_str.push('$');
    // As in SQL, `%` and `_` match a line break too.
    RegexBuilder::new(&regex_str)
        .dot_matches_new_line(true)
        .size_limit(10 * 1024 * 1024)
        .build()
        .map_err(|e| format!("invalid LIKE/ILIKE pattern: {e}"))
}

/// Maximum byte length for a `Regex`/`Like`/`ILike` pattern. Patterns
/// beyond this are rejected before ever reaching a regex builder.
pub const MAX_FILTER_PATTERN_LENGTH: usize = 64 * 1024;

/// Most different patterns one request may carry.
pub const MAX_FILTER_PATTERNS: usize = 64;
/// Most bytes of different patterns one request may carry.
pub const MAX_FILTER_PATTERNS_BYTES: usize = 128 * 1024;

/// Kind of a pattern: equal text compiles to another program for each.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PatternKind {
    Regex = 0,
    Like = 1,
    ILike = 2,
}

/// Patterns seen so far in one request; equal ones count and compile once.
#[derive(Default)]
pub struct PatternBudget {
    seen: TSet<(PatternKind, String)>,
    bytes: usize,
}

impl PatternBudget {
    fn admit(&mut self, kind: PatternKind, pattern: &str) -> Result<(), String> {
        if pattern.len() > MAX_FILTER_PATTERN_LENGTH {
            // Validate the oversized pattern still compiles, then discard
            // the program: oversized patterns are never cached.
            return compile_pattern(kind, pattern).map(drop);
        }
        let key = (kind, pattern.to_string());
        if self.seen.contains(&key) {
            return Ok(());
        }
        if self.seen.len() >= MAX_FILTER_PATTERNS {
            return Err(format!(
                "a request may use at most {MAX_FILTER_PATTERNS} different patterns"
            ));
        }
        if self.bytes + pattern.len() > MAX_FILTER_PATTERNS_BYTES {
            return Err(format!(
                "the patterns of a request exceed the {MAX_FILTER_PATTERNS_BYTES} byte cap"
            ));
        }
        let built = compile_pattern(kind, pattern)?;
        self.bytes += pattern.len();
        // #2727: publish the program built during validation so the
        // compile stage (`compile_filter`'s pattern arms) can reuse it
        // instead of building the same regex a second time.
        publish_pattern_program(kind, pattern, built);
        self.seen.insert(key);
        Ok(())
    }
}

// #2727: request-scoped (not global) validated-program cache.
tokio::task_local! {
    // Programs built by successful, budgeted admission, keyed by
    // `(kind, pattern)`: the compile stage (`compile_filter`'s pattern
    // arms) and the batch-read scan stage would otherwise rebuild every
    // program a second time. Scoped per request via `PatternBudget::scope`;
    // a lookup outside a scope is simply a miss (standalone paths build
    // locally).
    static PATTERN_PROGRAMS: std::cell::RefCell<TMap<(PatternKind, String), Regex>>;
}

impl PatternBudget {
    /// Run `fut` — the batch executor future — with a per-request
    /// validated-program cache. Every pattern admitted by the budgeted
    /// validation inside `fut` publishes its compiled program here, and
    /// `build_regex`/`build_like_regex` consult it before building.
    pub async fn scope<F: std::future::Future>(fut: F) -> F::Output {
        PATTERN_PROGRAMS
            .scope(std::cell::RefCell::new(TMap::default()), fut)
            .await
    }
}

fn publish_pattern_program(kind: PatternKind, pattern: &str, regex: Regex) {
    // Admission-time publish: a no-op outside a `PatternBudget::scope`.
    // The cache is capped at one request's own pattern-count budget, so
    // its footprint stays within that request's cap.
    let _ = PATTERN_PROGRAMS.try_with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_FILTER_PATTERNS {
            cache.clear();
        }
        cache.insert((kind, pattern.to_string()), regex);
    });
}

/// Shared program for `(kind, pattern)` if a prior validation built it.
pub(crate) fn cached_pattern_program(kind: PatternKind, pattern: &str) -> Option<Regex> {
    PATTERN_PROGRAMS
        .try_with(|cache| cache.borrow().get(&(kind, pattern.to_string())).cloned())
        .ok()
        .flatten()
}

#[cfg(test)]
thread_local! {
    static TEST_PATTERN_BUILDS: std::sync::atomic::AtomicUsize =
        const { std::sync::atomic::AtomicUsize::new(0) };
}

/// Zero the builder-call oracle (call at the start of a regression test).
#[cfg(test)]
pub(crate) fn reset_pattern_builds() {
    TEST_PATTERN_BUILDS.with(|count| count.store(0, std::sync::atomic::Ordering::Relaxed));
}

/// Builder calls since the last reset (test oracle only).
#[cfg(test)]
pub(crate) fn pattern_builds() -> usize {
    TEST_PATTERN_BUILDS.with(|count| count.load(std::sync::atomic::Ordering::Relaxed))
}

/// One entry of the combined `Filter`/`FilterValue` pattern-walk stack.
enum PatternNode<'a> {
    Filter(&'a Filter),
    Value(&'a FilterValue),
    SelectExpr(&'a shamir_query_types::read::SelectExpr),
}

/// Validate every `Regex`/`Like`/`ILike` pattern reachable from `filter`
/// (including patterns nested inside a `$cond`'s `condition`) is within
/// [`MAX_FILTER_PATTERN_LENGTH`] AND compiles successfully.
///
/// Uses an explicit heap-allocated stack (iterative, no unbounded
/// recursion) — mirrors `check_filter_depth`'s traversal shape so this
/// checker cannot itself stack-overflow on a pathologically deep tree.
pub fn check_filter_patterns(filter: &Filter) -> Result<(), String> {
    check_filter_patterns_within(filter, &mut PatternBudget::default())
}

/// [`check_filter_patterns`] against the budget of the whole request.
pub fn check_filter_patterns_within(
    filter: &Filter,
    budget: &mut PatternBudget,
) -> Result<(), String> {
    walk_patterns(&mut vec![PatternNode::Filter(filter)], budget)
}

pub fn check_filter_value_patterns(
    value: &FilterValue,
    budget: &mut PatternBudget,
) -> Result<(), String> {
    walk_patterns(&mut vec![PatternNode::Value(value)], budget)
}

pub fn check_select_expr_patterns(
    expr: &shamir_query_types::read::SelectExpr,
    budget: &mut PatternBudget,
) -> Result<(), String> {
    walk_patterns(&mut vec![PatternNode::SelectExpr(expr)], budget)
}

fn walk_patterns(
    stack: &mut Vec<PatternNode<'_>>,
    budget: &mut PatternBudget,
) -> Result<(), String> {
    while let Some(node) = stack.pop() {
        match node {
            PatternNode::Filter(filter) => check_and_push_filter(filter, stack, budget)?,
            PatternNode::Value(value) => push_value_children(value, stack),
            PatternNode::SelectExpr(expr) => push_select_expr_children(expr, stack),
        }
    }
    Ok(())
}

/// Inspect a filter's pattern, if any, and enqueue its nested surfaces.
fn check_and_push_filter<'a>(
    filter: &'a Filter,
    stack: &mut Vec<PatternNode<'a>>,
    budget: &mut PatternBudget,
) -> Result<(), String> {
    match filter {
        Filter::And { filters } | Filter::Or { filters } => {
            for f in filters {
                stack.push(PatternNode::Filter(f));
            }
        }
        Filter::Not { filter } => stack.push(PatternNode::Filter(filter)),
        Filter::Like { pattern, .. } => budget.admit(PatternKind::Like, pattern)?,
        Filter::ILike { pattern, .. } => budget.admit(PatternKind::ILike, pattern)?,
        Filter::Regex { pattern, .. } => budget.admit(PatternKind::Regex, pattern)?,
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::FieldEq { value, .. }
        | Filter::Contains { value, .. } => stack.push(PatternNode::Value(value)),
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => {
            for v in values {
                stack.push(PatternNode::Value(v));
            }
        }
        Filter::Between { from, to, .. } => {
            stack.push(PatternNode::Value(from));
            stack.push(PatternNode::Value(to));
        }
        Filter::ValueCompare { left, right, .. } => {
            stack.push(PatternNode::Value(left));
            stack.push(PatternNode::Value(right));
        }
        Filter::Computed {
            expr_args, value, ..
        } => {
            if let Some(args) = expr_args {
                for a in args {
                    stack.push(PatternNode::Value(a));
                }
            }
            stack.push(PatternNode::Value(value));
        }
        Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. }
        | Filter::Fts { .. }
        | Filter::VectorSimilarity { .. } => {}
    }
    Ok(())
}

/// Push `value`'s immediate `FilterValue`/`Filter` children onto the
/// pattern-walk stack (a `$cond`'s `condition` is a nested `Filter` that may
/// itself carry a `Like`/`Regex` leaf).
fn push_value_children<'a>(value: &'a FilterValue, stack: &mut Vec<PatternNode<'a>>) {
    match value {
        FilterValue::Array(items) => {
            for item in items {
                stack.push(PatternNode::Value(item));
            }
        }
        FilterValue::FnCall { call } => {
            for arg in call.args() {
                stack.push(PatternNode::Value(arg));
            }
        }
        FilterValue::Expr { expr } => {
            for arg in &expr.args {
                stack.push(PatternNode::Value(arg));
            }
        }
        FilterValue::Cond { cond } => {
            stack.push(PatternNode::Filter(cond.condition.as_ref()));
            stack.push(PatternNode::Value(&cond.then));
            stack.push(PatternNode::Value(&cond.or_else));
        }
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::String(_)
        | FilterValue::Binary(_)
        | FilterValue::FieldRef { .. }
        | FilterValue::QueryRef { .. }
        | FilterValue::Param { .. }
        // Reactive built-ins (wire tag 16) are event-scope fields, never
        // evaluated on this path: typed refusal, no regex patterns.
        | FilterValue::Reactive { .. }
        // Row-10 reflective / literal-document operands carry no regex
        // patterns.
        | FilterValue::LiteralKey { .. }
        | FilterValue::Navigation { .. }
        | FilterValue::LiteralDocument { .. } => {}
    }
}

fn push_select_expr_children<'a>(
    expr: &'a shamir_query_types::read::SelectExpr,
    stack: &mut Vec<PatternNode<'a>>,
) {
    use shamir_query_types::read::SelectExpr;
    match expr {
        SelectExpr::Add { left, right }
        | SelectExpr::Sub { left, right }
        | SelectExpr::Mul { left, right }
        | SelectExpr::Div { left, right } => {
            stack.push(PatternNode::SelectExpr(left));
            stack.push(PatternNode::SelectExpr(right));
        }
        SelectExpr::Field { .. } | SelectExpr::Literal { .. } => {}
    }
}

/// Validate one pattern with the SAME builder `compile_filter` uses, so
/// "validates" and "will compile at execution time" cannot drift apart.
fn compile_pattern(kind: PatternKind, pattern: &str) -> Result<Regex, String> {
    match kind {
        PatternKind::Regex => build_regex(pattern),
        PatternKind::Like => build_like_regex(pattern, false),
        PatternKind::ILike => build_like_regex(pattern, true),
    }
}

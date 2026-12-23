//! Batch query planner.
//!
//! Analyzes dependencies between queries and creates an execution plan
//! that maximizes parallelism while respecting dependencies.
//!
//! # How It Works
//!
//! 1. **Extract Dependencies**: Scans all filters for numeric query-slot references
//! 2. **Validate**: Checks for unknown slots and cycles
//! 3. **Calculate Depth**: Ensures dependency chain isn't too deep
//! 4. **Topological Sort**: Groups queries into LOGICAL stages
//!
//! # Stages are a logical grouping, not a parallelism guarantee
//!
//! A "stage" groups queries whose dependencies are all satisfied by earlier
//! stages — i.e. queries within one stage are independent of each other and
//! COULD run concurrently. Whether the executor actually drives them
//! concurrently is a separate, independent decision: the current executor
//! (`shamir-engine::query::batch::batch_execute::execute_plan_impl`) runs
//! every stage's queries sequentially on one task. A `try_join_all`-based
//! concurrent-stage experiment was tried and measured as a no-op for
//! in-memory CPU-bound workloads (no `.await` suspension points to yield
//! on); see that module's doc comment for the measurement and the
//! `tokio::spawn`-per-query design this is deferred to. See
//! `docs/dev-artifacts/design/oql-01-stage-parallelism-adr.md` for the
//! decision record.
//!
//! # $query Validation Strategy
//!
//! We use **strict validation**: all query-slot references must point to slots
//! that exist in the same batch. If a reference is invalid, we return
//! `BatchError::UnknownAlias` at planning time.
//!
//! - Catches invalid slots immediately
//! - Prevents silent data corruption in write operations
//! - Fails fast with clear error instead of producing wrong results
//! - Dependencies are extracted from typed query references
//!
//! See `batch/README.md` for detailed rationale.
//!
//! # Example
//!
//! ```text
//! Input queries: { 1: {...}, 2: {...}, 3: {...}, 4: {...} }
//!
//! Dependencies:
//!   1 -> {}
//!   2 -> {}
//!   3 -> {1, 2}
//!   4 -> {3}
//!
//! Output stages: [[1, 2], [3], [4]]
//! ```
//!
//! Stage 1 runs slots 1 and 2 in parallel.
//! Stage 2 runs slot 3 after Stage 1 completes.
//! Stage 3 runs slot 4 after Stage 2 completes.

use std::collections::VecDeque;

use crate::batch::{
    BatchError, BatchLimits, BatchOp, BatchPlan, BatchTreeVisitor, EdgeKind, QueryEntry,
};
use crate::filter::{Filter, FilterValue};
use crate::read::{OpSlot, SelectExpr};
use crate::wire::nesting_limit_in;
use crate::write::DVal;
use shamir_collections::{new_map, new_set, TFxSet, TMap, TSet};

/// Maximum nesting depth for the planner's value/filter extraction walks.
/// Bounds native recursion on attacker-shaped trees BEFORE the engine's own
/// filter-depth validation runs (planning precedes it).
pub(super) const MAX_EXTRACT_DEPTH: usize = 256;

/// Batch query planner.
///
/// Creates execution plans from query entries with automatic
/// dependency detection and parallel stage grouping.
///
/// # Example
///
/// ```rust,ignore
/// use shamir_db::query::batch::{BatchPlanner, BatchLimits, QueryEntry};
/// use shamir_db::types::common::new_map;
///
/// let mut queries = new_map();
/// queries.insert(OpSlot(1), QueryEntry::from(ReadQuery::new("users")));
/// queries.insert(OpSlot(2), QueryEntry::from(ReadQuery::new("orders")));
///
/// let plan = BatchPlanner::plan(&queries, &BatchLimits::default())?;
/// println!("Stages: {:?}", plan.stages);
/// ```
pub struct BatchPlanner;

impl BatchPlanner {
    /// Create an execution plan from query entries.
    ///
    /// # Returns
    ///
    /// - `Ok(BatchPlan)` with stages for parallel execution
    /// - `Err(BatchError)` if validation fails
    ///
    /// # Errors
    ///
    /// - `TooManyQueries`: More queries than `limits.max_queries`
    /// - `UnknownAlias`: Reference to a non-existent operation slot
    /// - `CircularDependency`: Cycle in dependency graph
    /// - `TooDeep`: Dependency chain exceeds `limits.max_dependency_depth`
    pub fn plan(
        queries: &TMap<OpSlot, QueryEntry>,
        limits: &BatchLimits,
    ) -> Result<BatchPlan, BatchError> {
        // Check query count
        if queries.len() > limits.max_queries {
            return Err(BatchError::TooManyQueries {
                count: queries.len(),
                max: limits.max_queries,
            });
        }

        // Check static sub-batch nesting depth using the shared iterative visitor.
        let nesting = Self::max_nesting_depth_of_ops(queries);
        if nesting > limits.max_nesting_depth {
            return Err(BatchError::NestingTooDeep {
                depth: nesting,
                max: limits.max_nesting_depth,
            });
        }

        // Static DoS gate for `ForEach` nodes whose `over` is a literal
        // array (Epic04/B, #653; ADR Decision 3): the iteration count is
        // known at plan time, so fold `iterations × body.len()` into the
        // SAME budget `max_queries` already enforces — a `ForEach` node
        // contributes that product as "virtual op units" to the parent's
        // total, not just its own single node. This closes the DoS hole a
        // small-looking `ForEach` wrapping a large body would otherwise
        // open. Dynamic `over` (a `$query`-column-ref) has no known length
        // at plan time — the planner is a pure DTO crate with no I/O — so
        // it is gated only by the runtime check immediately before
        // iteration 0 (`BatchLimits::max_iterations`, engine-side).
        // Units are summed across all sibling nodes before the single check,
        // so two literal `ForEach` products accumulate into the same budget.
        let mut static_units = 0usize;
        for entry in queries.values() {
            let units = match &entry.op {
                BatchOp::ForEach(fe) => match &fe.over {
                    crate::filter::FilterValue::Array(items) => {
                        items.len().saturating_mul(fe.batch.queries.len()).max(1)
                    }
                    _ => 1,
                },
                _ => 1,
            };
            static_units = static_units.saturating_add(units);
        }
        if static_units > limits.max_queries {
            return Err(BatchError::TooManyQueries {
                count: static_units,
                max: limits.max_queries,
            });
        }

        let mut total_queries = 0u64;
        let mut total_work = 0u64;
        for visit in BatchTreeVisitor::new(queries) {
            total_queries = total_queries.saturating_add(1);
            total_work = total_work.saturating_add(visit.multiplier);
        }
        if total_queries > limits.max_total_queries as u64 {
            return Err(BatchError::LimitExceeded {
                kind: crate::batch::LimitKind::TotalQueries,
                actual: total_queries,
                max: limits.max_total_queries as u64,
            });
        }
        if total_work > limits.max_total_work {
            return Err(BatchError::LimitExceeded {
                kind: crate::batch::LimitKind::Work,
                actual: total_work,
                max: limits.max_total_work,
            });
        }

        // Operation slots are keys in the map (no duplicates possible).
        let alias_order: Vec<OpSlot> = queries.keys().copied().collect();

        // Extract dependencies for each operation slot, tagging each edge with its
        // provenance (Explicit from `after`, DataFlow from a typed query reference, or
        // Both when the same slot is named by both sources).
        let mut dependencies: TMap<OpSlot, TSet<OpSlot>> = new_map();
        let mut edge_provenance: TMap<OpSlot, TMap<OpSlot, EdgeKind>> = new_map();

        for (alias, entry) in queries {
            let mut data_flow_deps = Self::extract_dependencies(&entry.op, *alias)?;

            // Epic03/B (#645): `when: Option<Filter>` participates in the
            // DAG exactly like a WHERE clause's `$query` refs — a `when`
            // that gates on another alias's result must run after that
            // alias, and (per ADR Decision 2) must cascade-skip if that
            // alias is itself skipped. Reuses the same (bug-#642-fixed)
            // `extract_deps_from_filter`/`extract_deps_from_filter_value`
            // leaf extractor as WHERE.
            if let Some(when_filter) = &entry.when {
                // #651 defensive check: reject OLD field-based comparison
                // variants inside `when` BEFORE any execution — they
                // resolve a `FieldPath` against a record that does not
                // exist in a `when` context, and would otherwise silently
                // fold to a fixed result (see `QueryRunner::resolve_skip`).
                if Self::contains_field_based_comparison(when_filter, 0) {
                    return Err(BatchError::InvalidWhenFilter {
                        alias: *alias,
                        message: "field-based comparisons are not meaningful inside `when` \
                            (no record exists) — use Filter::ValueCompare for value-vs-value \
                            comparisons instead"
                            .to_string(),
                    });
                }
                Self::extract_deps_from_filter(when_filter, &mut data_flow_deps, 0)?;
            }

            let mut provenance: TMap<OpSlot, EdgeKind> = data_flow_deps
                .into_iter()
                .map(|dep| (dep, EdgeKind::DataFlow))
                .collect();

            // Merge explicit ordering dependencies from `after`, keyed by slot.
            for dep in &entry.after {
                provenance
                    .entry(*dep)
                    .and_modify(|kind| *kind = kind.merge(EdgeKind::Explicit))
                    .or_insert(EdgeKind::Explicit);
            }

            for dep in provenance.keys() {
                if !queries.contains_key(dep) {
                    return Err(BatchError::UnknownAlias {
                        alias: *dep,
                        referenced_by: *alias,
                    });
                }
            }
            dependencies.insert(*alias, provenance.keys().copied().collect());
            edge_provenance.insert(*alias, provenance);
        }

        // Check for cycles
        if let Some(cycle) = Self::detect_cycle(&dependencies) {
            return Err(BatchError::CircularDependency { cycle });
        }

        // Check depth
        let depth = Self::calculate_max_depth(&dependencies);
        if depth > limits.max_dependency_depth {
            return Err(BatchError::TooDeep {
                depth,
                max: limits.max_dependency_depth,
            });
        }

        // Topological sort into stages
        let stages = Self::topological_sort(&dependencies, &alias_order);

        Ok(BatchPlan {
            stages,
            aliases: alias_order,
            dependencies,
            edge_provenance,
        })
    }

    /// Extract all typed query references from a batch operation.
    fn extract_dependencies(op: &BatchOp, alias: OpSlot) -> Result<TSet<OpSlot>, BatchError> {
        let mut deps: TSet<OpSlot> = new_set();

        match op {
            BatchOp::Read(query) => {
                if let Some(filter) = &query.r#where {
                    Self::extract_deps_from_filter(filter, &mut deps, 0)?;
                }
                for item in &query.select.items {
                    match item {
                        crate::read::SelectItem::Function { args, .. } => {
                            for arg in args {
                                Self::extract_deps_from_filter_value(arg, &mut deps, 0)?;
                            }
                        }
                        crate::read::SelectItem::AggregateFn { args, input, .. } => {
                            for arg in args {
                                Self::extract_deps_from_filter_value(arg, &mut deps, 0)?;
                            }
                            if let Some(input) = input {
                                Self::extract_deps_from_filter_value(input, &mut deps, 0)?;
                            }
                        }
                        crate::read::SelectItem::Aggregate { input, .. } => {
                            if let Some(input) = input {
                                Self::extract_deps_from_filter_value(input, &mut deps, 0)?;
                            }
                        }
                        crate::read::SelectItem::Expression { expr, .. } => {
                            // `to_filter_value` recurses with no depth
                            // state: probe the INPUT tree iteratively
                            // (mirrors `value_height_bounded`) first.
                            if !Self::select_expr_height_bounded(expr, MAX_EXTRACT_DEPTH) {
                                return Err(BatchError::NestingTooDeep {
                                    depth: MAX_EXTRACT_DEPTH,
                                    max: MAX_EXTRACT_DEPTH,
                                });
                            }
                            let fv = expr.to_filter_value();
                            Self::extract_deps_from_filter_value(&fv, &mut deps, 0)?;
                        }
                        crate::read::SelectItem::All
                        | crate::read::SelectItem::Field { .. }
                        | crate::read::SelectItem::CountAll { .. } => {}
                    }
                }
                // RV-QUERY-BUILDER-E8D88CD7: a HAVING `$query` ref is a data
                // ref like WHERE's; without this edge `build_resolved_refs`
                // never exposes the producer's result to HAVING.
                if let Some(having) = query.group_by.as_ref().and_then(|g| g.having.as_ref()) {
                    Self::extract_deps_from_filter(having, &mut deps, 0)?;
                }
            }
            BatchOp::Update(update) => {
                if let Some(filter) = &update.where_clause {
                    Self::extract_deps_from_filter(filter, &mut deps, 0)?;
                }
                Self::extract_deps_from_dval(&update.set, &mut deps, alias, 0)?;
            }
            BatchOp::Set(set) => {
                Self::extract_deps_from_dval(&set.key, &mut deps, alias, 0)?;
                Self::extract_deps_from_dval(&set.value, &mut deps, alias, 0)?;
            }
            BatchOp::Delete(delete) => {
                Self::extract_deps_from_filter(&delete.where_clause, &mut deps, 0)?;
            }
            // Insert records (wire §8–§9): each BIN is either a literal
            // storage row or an executable-write template. Template EXT +1
            // payloads carry strict numeric executable FilterValues whose
            // `$query` refs are real data-flow dependencies — they must
            // become graph edges so the producer runs first (mixed
            // literal/template records are visited in declaration order,
            // without partitioning or reordering). The shared extractor in
            // `write/types.rs` re-validates every record's raw bytes and
            // fails closed with a static error, so malformed template bytes
            // abort planning BEFORE any execution or mutation; the graph
            // then rejects unknown slots and cycles as for any other op.
            BatchOp::Insert(insert) => {
                for record in &insert.records_idmsgpack {
                    let operands = crate::write::types::insert_record_template_operands(record)
                        .map_err(|message| BatchError::QueryError {
                            alias: format!("{alias:?}"),
                            message: message.to_owned(),
                            code: Some(match nesting_limit_in(message) {
                                Some(_) => "nesting_too_deep".to_owned(),
                                None => "validation".to_owned(),
                            }),
                        })?;
                    for operand in &operands {
                        Self::extract_deps_from_filter_value(operand, &mut deps, 0)?;
                    }
                }
            }
            // Stored-procedure call: scan positional params for `$query` refs
            // so a Call participates in the topological order (runs after any
            // query whose result it consumes as an argument).
            BatchOp::Call(call_op) => {
                for fv in &call_op.params {
                    Self::extract_deps_from_filter_value(fv, &mut deps, 0)?;
                }
            }
            // Sub-batch: outer deps come exclusively from `bind` values.
            // Do NOT descend into the inner batch's queries — those are
            // planned recursively at execution time (P3).
            BatchOp::Batch(sub) => {
                for fv in sub.bind.values() {
                    Self::extract_deps_from_filter_value(fv, &mut deps, 0)?;
                }
            }
            // ForEach loop (Epic04/B, #653): outer deps come exclusively
            // from `over` — the iteration source. Do NOT descend into the
            // loop body's queries — those are planned recursively at
            // execution time (K times), mirroring `Batch(sub)` above.
            BatchOp::ForEach(fe) => {
                Self::extract_deps_from_filter_value(&fe.over, &mut deps, 0)?;
            }
            // Admin ops have no query dependencies
            _ => {}
        }

        Ok(deps)
    }

    /// Extract dependencies from an UpdateOp DVal tree. Executable leaves
    /// are already decoded FilterValues; document maps use field ids and are
    /// traversed independently of InsertOp's QueryValue representation.
    fn extract_deps_from_dval(
        value: &DVal,
        deps: &mut TSet<OpSlot>,
        alias: OpSlot,
        depth: usize,
    ) -> Result<(), BatchError> {
        if depth > MAX_EXTRACT_DEPTH {
            return Err(BatchError::NestingTooDeep {
                depth,
                max: MAX_EXTRACT_DEPTH,
            });
        }
        match value {
            DVal::Map(map) => {
                for child in map.values() {
                    Self::extract_deps_from_dval(child, deps, alias, depth + 1)?;
                }
            }
            DVal::Array(values) => {
                for child in values {
                    Self::extract_deps_from_dval(child, deps, alias, depth + 1)?;
                }
            }
            DVal::Executable(value) => {
                if let FilterValue::Cond { cond } = value {
                    let invalid = Self::contains_field_based_comparison(&cond.condition, depth + 1)
                        || Self::filter_value_contains_field_based_comparison(
                            &cond.then,
                            depth + 1,
                        )
                        || Self::filter_value_contains_field_based_comparison(
                            &cond.or_else,
                            depth + 1,
                        );
                    if invalid {
                        return Err(BatchError::InvalidCondCondition {
                            alias,
                            message: "field-based comparisons are not meaningful inside `$cond`'s condition when used in a write value (no record exists) — use Filter::ValueCompare for value-vs-value comparisons instead".to_string(),
                        });
                    }
                }
                Self::extract_deps_from_filter_value(value, deps, depth + 1)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Extract dependencies from a filter. Depth-bounded: `depth` caps the
    /// recursion so an attacker-shaped filter tree cannot overflow the stack
    /// before the engine's own filter-depth validation runs.
    fn extract_deps_from_filter(
        filter: &Filter,
        deps: &mut TSet<OpSlot>,
        depth: usize,
    ) -> Result<(), BatchError> {
        if depth > MAX_EXTRACT_DEPTH {
            return Err(BatchError::NestingTooDeep {
                depth,
                max: MAX_EXTRACT_DEPTH,
            });
        }
        match filter {
            Filter::Eq { value, .. }
            | Filter::Ne { value, .. }
            | Filter::Gt { value, .. }
            | Filter::Gte { value, .. }
            | Filter::Lt { value, .. }
            | Filter::Lte { value, .. }
            | Filter::Contains { value, .. } => {
                Self::extract_deps_from_filter_value(value, deps, depth + 1)?;
            }
            Filter::In { values, .. } | Filter::NotIn { values, .. } => {
                for v in values {
                    Self::extract_deps_from_filter_value(v, deps, depth + 1)?;
                }
            }
            Filter::Between { from, to, .. } => {
                Self::extract_deps_from_filter_value(from, deps, depth + 1)?;
                Self::extract_deps_from_filter_value(to, deps, depth + 1)?;
            }
            Filter::ContainsAny { values, .. } | Filter::ContainsAll { values, .. } => {
                for v in values {
                    Self::extract_deps_from_filter_value(v, deps, depth + 1)?;
                }
            }
            Filter::And { filters } | Filter::Or { filters } => {
                for f in filters {
                    Self::extract_deps_from_filter(f, deps, depth + 1)?;
                }
            }
            Filter::Not { filter } => {
                Self::extract_deps_from_filter(filter, deps, depth + 1)?;
            }
            Filter::FieldEq { value, .. } => {
                Self::extract_deps_from_filter_value(value, deps, depth + 1)?;
            }
            // Filters without FilterValue
            Filter::Like { .. }
            | Filter::ILike { .. }
            | Filter::Regex { .. }
            | Filter::IsNull { .. }
            | Filter::IsNotNull { .. }
            | Filter::Exists { .. }
            | Filter::NotExists { .. }
            | Filter::Fts { .. }
            | Filter::VectorSimilarity { .. } => {}
            Filter::Computed {
                value, expr_args, ..
            } => {
                Self::extract_deps_from_filter_value(value, deps, depth + 1)?;
                if let Some(args) = expr_args {
                    for v in args {
                        Self::extract_deps_from_filter_value(v, deps, depth + 1)?;
                    }
                }
            }
            Filter::ValueCompare { left, right, .. } => {
                Self::extract_deps_from_filter_value(left, deps, depth + 1)?;
                Self::extract_deps_from_filter_value(right, deps, depth + 1)?;
            }
        }
        Ok(())
    }

    /// Extract dependencies from a filter value.
    ///
    /// Bug #642 fix: `FilterValue::Cond`/`Expr`/`FnCall` can each carry a
    /// nested `FilterValue::QueryRef` (a `$query` reference inside a
    /// `$cond`'s `then`/`or_else`, an `$expr`'s `args`, or a `FnCall`'s
    /// `args`) — these must recurse into the same extractor, otherwise the
    /// referenced alias silently drops out of the dependency graph (wrong
    /// topological order, and — for `when` — no cascade on skip). This is
    /// the single shared leaf-level extractor for both WHERE-`Filter` trees
    /// and (Epic03/B) `when`-`Filter` trees; fixing it here benefits both.
    /// Depth-bounded via `depth`/[`MAX_EXTRACT_DEPTH`] — the planner runs
    /// before the engine's filter-depth validation.
    fn extract_deps_from_filter_value(
        value: &crate::filter::FilterValue,
        deps: &mut TSet<OpSlot>,
        depth: usize,
    ) -> Result<(), BatchError> {
        if depth > MAX_EXTRACT_DEPTH {
            return Err(BatchError::NestingTooDeep {
                depth,
                max: MAX_EXTRACT_DEPTH,
            });
        }
        match value {
            FilterValue::Array(arr) => {
                for v in arr {
                    Self::extract_deps_from_filter_value(v, deps, depth + 1)?;
                }
            }
            FilterValue::QueryRef { reference } => {
                deps.insert(reference.op);
            }
            FilterValue::Cond { cond } => {
                Self::extract_deps_from_filter(&cond.condition, deps, depth + 1)?;
                Self::extract_deps_from_filter_value(&cond.then, deps, depth + 1)?;
                Self::extract_deps_from_filter_value(&cond.or_else, deps, depth + 1)?;
            }
            FilterValue::Expr { expr } => {
                for arg in &expr.args {
                    Self::extract_deps_from_filter_value(arg, deps, depth + 1)?;
                }
            }
            FilterValue::FnCall { call } => {
                for arg in call.args() {
                    Self::extract_deps_from_filter_value(arg, deps, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Detect cycle in the dependency graph — ITERATIVE DFS (white-gray-black
    /// with an explicit stack). The cycle check precedes the depth rejection,
    /// so its walk depth must not scale with an attacker-controlled alias
    /// chain length.
    fn detect_cycle(deps: &TMap<OpSlot, TSet<OpSlot>>) -> Option<Vec<OpSlot>> {
        let mut white: TFxSet<OpSlot> = deps.keys().copied().collect();
        let mut black: TFxSet<OpSlot> = TFxSet::default();
        let all_nodes: Vec<OpSlot> = deps.keys().copied().collect();
        for start in all_nodes {
            if !white.contains(&start) {
                continue;
            }
            // Explicit-stack DFS: gray set == nodes on the current path.
            let mut gray: TFxSet<OpSlot> = TFxSet::default();
            let mut path: Vec<OpSlot> = Vec::new();
            let mut stack: Vec<(OpSlot, usize)> = Vec::new();
            white.remove(&start);
            gray.insert(start);
            path.push(start);
            stack.push((start, 0));

            while let Some(top) = stack.last_mut() {
                let (node, idx) = *top;
                let next = deps.get(&node).and_then(|ns| ns.iter().nth(idx));
                if let Some(n) = next {
                    top.1 += 1;
                    let nb = *n;
                    if gray.contains(&nb) {
                        let cycle_start = path.iter().position(|&x| x == nb)?;
                        return Some(path[cycle_start..].to_vec());
                    }
                    if white.contains(&nb) {
                        white.remove(&nb);
                        gray.insert(nb);
                        path.push(nb);
                        stack.push((nb, 0));
                    }
                } else {
                    stack.pop();
                    gray.remove(&node);
                    black.insert(node);
                    path.pop();
                }
            }
        }

        None
    }

    /// Iterative (explicit-stack) height check on a `SelectExpr` tree —
    /// proves that
    /// `to_filter_value`'s recursive translation cannot overflow.
    fn select_expr_height_bounded(expr: &crate::read::SelectExpr, cap: usize) -> bool {
        let mut stack: Vec<(&SelectExpr, usize)> = vec![(expr, 1)];
        while let Some((e, h)) = stack.pop() {
            if h > cap {
                return false;
            }
            if let SelectExpr::Add { left, right }
            | SelectExpr::Sub { left, right }
            | SelectExpr::Mul { left, right }
            | SelectExpr::Div { left, right } = e
            {
                stack.push((left, h + 1));
                stack.push((right, h + 1));
            }
        }
        true
    }

    /// Calculate maximum dependency depth with iterative Kahn wave counting.
    ///
    /// `deps` maps node → its DEPENDENCIES, so `in_degree[node]` = number of
    /// dependencies: the initial frontier is the no-dependency nodes and the
    /// wave walk must traverse the REVERSE adjacency (dep → dependents),
    /// exactly like [`Self::topological_sort`] below.
    fn calculate_max_depth(deps: &TMap<OpSlot, TSet<OpSlot>>) -> usize {
        let mut in_degree: TMap<OpSlot, usize> = deps.iter().map(|(k, v)| (*k, v.len())).collect();
        let mut reverse_adj: TMap<OpSlot, Vec<OpSlot>> =
            deps.keys().map(|k| (*k, vec![])).collect();
        for (node, neighbors) in deps {
            for n in neighbors {
                if let Some(list) = reverse_adj.get_mut(n) {
                    list.push(*node);
                }
            }
        }

        let mut frontier: Vec<OpSlot> = in_degree
            .iter()
            .filter(|&(_, &d)| d == 0)
            .map(|(&k, _)| k)
            .collect();
        let mut waves = 0usize;
        while !frontier.is_empty() {
            waves += 1;
            let mut next: Vec<OpSlot> = Vec::new();
            for node in &frontier {
                if let Some(dependents) = reverse_adj.get(node) {
                    for n in dependents {
                        if let Some(deg) = in_degree.get_mut(n) {
                            *deg -= 1;
                            if *deg == 0 {
                                next.push(*n);
                            }
                        }
                    }
                }
            }
            frontier = next;
        }
        waves.saturating_sub(1)
    }

    /// Compute maximum static body nesting depth with the shared visitor.
    /// Outer batch = 0; Batch and ForEach each add 1, even for empty bodies.
    fn max_nesting_depth_of_ops(queries: &TMap<OpSlot, QueryEntry>) -> usize {
        BatchTreeVisitor::new(queries)
            .filter_map(|visit| visit.body_depth())
            .max()
            .unwrap_or(0)
    }

    /// Topological sort into parallel stages using Kahn's algorithm — O(V+E).
    ///
    /// Each stage contains queries whose dependencies are all satisfied
    /// by previous stages. Ties within a stage are broken by insertion order
    /// (`order` slice) for deterministic output.
    fn topological_sort(deps: &TMap<OpSlot, TSet<OpSlot>>, order: &[OpSlot]) -> Vec<Vec<OpSlot>> {
        let pos: TMap<OpSlot, usize> = order.iter().enumerate().map(|(i, s)| (*s, i)).collect();
        let mut in_degree: TMap<OpSlot, usize> = deps.keys().map(|k| (*k, deps[k].len())).collect();
        let mut reverse_adj: TMap<OpSlot, Vec<OpSlot>> =
            deps.keys().map(|k| (*k, vec![])).collect();
        for (node, neighbors) in deps {
            for n in neighbors {
                if let Some(list) = reverse_adj.get_mut(n) {
                    list.push(*node);
                }
            }
        }

        // Seed the queue with zero-in-degree nodes (no dependencies).
        let mut queue: VecDeque<OpSlot> = in_degree
            .iter()
            .filter_map(|(&k, &v)| if v == 0 { Some(k) } else { None })
            .collect();

        let mut stages: Vec<Vec<OpSlot>> = Vec::with_capacity(8);

        while !queue.is_empty() {
            // Collect the current wave, sort by original insertion order.
            let mut wave: Vec<OpSlot> = queue.drain(..).collect();
            wave.sort_by_key(|&s| pos.get(&s).copied().unwrap_or(usize::MAX));

            // For each completed node, decrement in-degree of dependents.
            for &node in &wave {
                if let Some(dependents) = reverse_adj.get(&node) {
                    for &dep_node in dependents {
                        if let Some(deg) = in_degree.get_mut(&dep_node) {
                            *deg -= 1;
                            if *deg == 0 {
                                queue.push_back(dep_node);
                            }
                        }
                    }
                }
            }

            stages.push(wave);
        }

        stages
    }
}

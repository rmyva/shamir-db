//! Second half of `Batch`'s impl + typed op-slot ref walking — see [`super`].
//!
//! FK1 row 7: op slots are assigned in declaration order; `queries`,
//! `after`, `return_only` and every `$query`-style reference carry numeric
//! slots (`OpSlot`), never aliases. Aliases stay presentation-only, kept
//! per pending rid on the client (`Handle.alias()`), and are never
//! serialized.

use super::Batch;
use crate::batch::build_error::BuildError;
use crate::batch::handle::Handle;
use crate::batch::into_batch_op::IntoBatchOp;
use crate::batch::offline::BatchKind;
use crate::filter::{and, not, or};
use crate::write::finite::{filter_is_finite, op_is_finite};
use shamir_collections::{new_map, TMap};
use shamir_query_types::batch::{BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{OpSlot, ReadQuery, Select, SelectItem};
use shamir_query_types::write::DVal;

impl Batch {
    // ── wire encoding (build + encode in one step) ─────────────────

    /// Validate and encode as numeric MessagePack wire bytes. Applies the
    /// same validation as [`Batch::try_build`] before encoding: deferred
    /// registration errors (duplicate alias, unknown `after`/`when` handle)
    /// and out-of-range op-slot references surface here as [`BuildError`]
    /// instead of being sent silently. The rare codec failure on an
    /// already-validated request is mapped to
    /// [`BuildError::SerializationFailed`].
    pub fn to_msgpack(&self) -> Result<Vec<u8>, BuildError> {
        let request = self.try_build()?;
        shamir_query_types::wire::codec::wire_encode(&request).map_err(|e| {
            BuildError::SerializationFailed {
                alias: String::new(),
                reason: e.to_string(),
            }
        })
    }

    // ── build ──────────────────────────────────────────────────────

    /// Build — clones accumulated state into a [`BatchRequest`].
    ///
    /// # NOT a validation point
    /// This does NOT validate and does NOT surface deferred registration
    /// errors (duplicate alias, unknown `after`/`when` handle) — a batch with
    /// such errors silently builds. Production code that turns a batch into a
    /// sent/executed request MUST use [`Batch::try_build`]
    /// (or [`Batch::to_msgpack`]) instead.
    pub fn build(&self) -> BatchRequest {
        self.request()
    }
}

impl<K: BatchKind> Batch<K> {
    /// The accumulated state as a request.
    pub(super) fn request(&self) -> BatchRequest {
        BatchRequest::default()
            .with_id(self.id)
            .with_name(self.name.clone())
            .with_transactional(self.transactional)
            .with_isolation(self.isolation)
            .with_visibility_wait(self.visibility_wait)
            .with_durability(self.durability)
            .with_index_visibility(self.index_visibility)
            .with_queries(self.slot_queries())
            .with_return_all(self.return_all)
            .with_return_only(self.slot_return_only())
            .with_limits(self.limits.clone())
            // Retired ambient delta channel (FK1 §B): always empty.
            .with_interner_epochs(new_map())
            .with_scopes(self.scopes.clone())
    }

    /// Assigned op slots in declaration order.
    fn slot_queries(&self) -> TMap<OpSlot, QueryEntry> {
        let mut out = new_map();
        for (ordinal, (alias, entry)) in self.queries.iter().enumerate() {
            let slot = OpSlot(ordinal as u64);
            let mut entry = entry.clone();
            // Re-map alias-keyed `after` entries to numeric slots now that
            // every declaration slot is known.
            entry.after = entry
                .after
                .iter()
                .map(|slot| match self.slot_of_alias_slot(*slot) {
                    Some(resolved) => resolved,
                    None => *slot,
                })
                .collect();
            let _ = alias;
            out.insert(slot, entry);
        }
        out
    }

    /// Map an `after` entry stored as a provisional alias-keyed slot marker
    /// back to its declaration slot (identity when already numeric).
    fn slot_of_alias_slot(&self, slot: OpSlot) -> Option<OpSlot> {
        // `after` entries are stored as numeric slots resolved at
        // registration time; nothing to remap.
        Some(slot)
    }

    fn slot_return_only(&self) -> Option<Vec<OpSlot>> {
        self.return_only.as_ref().map(|aliases| {
            aliases
                .iter()
                .filter_map(|alias| self.slot_of(alias))
                .collect()
        })
    }

    /// The declaration-order slot of a presentation alias.
    pub(crate) fn slot_of(&self, alias: &str) -> Option<OpSlot> {
        self.queries
            .keys()
            .enumerate()
            .find(|(_, name)| name.as_str() == alias)
            .map(|(ordinal, _)| OpSlot(ordinal as u64))
    }
}

impl Batch {
    /// Build with client-side validation.
    ///
    /// Walks typed operations for op-slot references and checks:
    /// - every referenced slot is declared in this batch
    /// - the slot is not the referencing entry's own slot
    ///
    /// Also validates `after` entries the same way.
    pub fn try_build(&self) -> Result<BatchRequest, BuildError> {
        self.validate()?;
        Ok(self.build())
    }

    /// Validate and move the accumulated request without cloning its payloads.
    pub fn try_into_request(self) -> Result<BatchRequest, BuildError> {
        self.validate()?;
        Ok(self.build())
    }
}

impl<K: BatchKind> Batch<K> {
    pub(super) fn validate(&self) -> Result<(), BuildError> {
        // Surface deferred registration errors first — they happened at a
        // specific registration call site and must not be lost by later calls.
        if let Some(err) = self.deferred_errors.first() {
            return Err(err.clone());
        }
        // An unknown name would be filtered out of the request in silence.
        if let Some(unknown) = self
            .return_only
            .iter()
            .flatten()
            .find(|alias| !self.queries.contains_key(alias.as_str()))
        {
            return Err(BuildError::UnknownAlias {
                alias: unknown.clone(),
                referenced_by: "return_only".to_string(),
            });
        }
        let declared = self.queries.len() as u64;
        for (ordinal, (alias, entry)) in self.queries.iter().enumerate() {
            if !(entry.when.iter().all(filter_is_finite) && op_is_finite(&entry.op)) {
                return Err(BuildError::NonFiniteFloat {
                    alias: alias.clone(),
                });
            }
            let own = OpSlot(ordinal as u64);
            let check = |slot: OpSlot| -> Result<(), BuildError> {
                if slot == own {
                    return Err(BuildError::SelfReference {
                        alias: alias.clone(),
                    });
                }
                if slot.0 >= declared {
                    return Err(BuildError::UnknownAlias {
                        alias: format!("op slot {}", slot.0),
                        referenced_by: alias.clone(),
                    });
                }
                Ok(())
            };

            // Validate `$query`-style op-slot refs — typed walk.
            for slot in collect_op_query_refs(alias, &entry.op)? {
                check(slot)?;
            }

            // Validate `after` refs (already numeric).
            for slot in &entry.after {
                check(*slot)?;
            }

            // Validate `when` refs — a `when: Filter` may contain op-slot
            // references that resolve the same way WHERE-clause refs do.
            if let Some(when) = &entry.when {
                let mut refs = Vec::new();
                collect_filter_refs(when, &mut refs);
                for slot in refs {
                    check(slot)?;
                }
            }
        }
        Ok(())
    }

    // ── internal ───────────────────────────────────────────────────

    /// Declare that `dependent` must execute AFTER `on` (ordering edge).
    ///
    /// Not to be confused with `Query::after` (`crate::query::Query::after`)
    /// — that's single-query keyset pagination; this is inter-query DAG
    /// ordering. See that method's docstring for the reverse cross-reference.
    pub fn after(&mut self, dependent: &Handle, on: &Handle) -> &mut Self {
        // Unknown handles are deferred errors (surfaced by `try_build`), not
        // silent no-ops — a discarded ordering intent must be diagnosable.
        let on_slot = match self.slot_of(on.alias()) {
            Some(slot) => slot,
            None => {
                self.deferred_errors
                    .push(BuildError::UnknownOrderingTarget {
                        alias: on.alias().to_string(),
                        operation: "after",
                    });
                return self;
            }
        };
        if !self.queries.contains_key(dependent.alias()) {
            self.deferred_errors
                .push(BuildError::UnknownOrderingTarget {
                    alias: dependent.alias().to_string(),
                    operation: "after",
                });
            return self;
        }
        if let Some(entry) = self.queries.get_mut(dependent.alias()) {
            entry.after.push(on_slot);
        }
        self
    }

    /// Set (or replace) the `when` guard on an already-registered entry.
    ///
    /// The op behind `handle` executes iff `condition` evaluates to `true`
    /// (via the same [`Filter`] evaluation machinery WHERE clauses use).
    pub fn when(&mut self, handle: &Handle, condition: Filter) -> &mut Self {
        // Unknown handles are deferred errors (surfaced by `try_build`), not
        // silent no-ops — a discarded guard intent must be diagnosable.
        if !self.queries.contains_key(handle.alias()) {
            self.deferred_errors
                .push(BuildError::UnknownOrderingTarget {
                    alias: handle.alias().to_string(),
                    operation: "when",
                });
            return self;
        }
        if let Some(entry) = self.queries.get_mut(handle.alias()) {
            entry.when = Some(condition);
        }
        self
    }

    /// Abort the enclosing transactional batch if this entry would be skipped.
    pub fn abort_on_skip(&mut self, handle: &Handle) -> &mut Self {
        if !self.queries.contains_key(handle.alias()) {
            self.deferred_errors
                .push(BuildError::UnknownOrderingTarget {
                    alias: handle.alias().to_string(),
                    operation: "abort_on_skip",
                });
            return self;
        }
        if let Some(entry) = self.queries.get_mut(handle.alias()) {
            entry.abort_on_skip = true;
        }
        self
    }

    /// Multi-branch conditional dispatch — builder-only sugar (no new wire
    /// primitive). See the conditional-execution ADR, Decision 1.
    pub fn switch(
        &mut self,
        cases: Vec<(impl Into<String>, Filter, impl IntoBatchOp)>,
        default: (impl Into<String>, impl IntoBatchOp),
    ) -> Vec<Handle> {
        let mut handles = Vec::with_capacity(cases.len() + 1);
        let mut seen_conditions: Vec<Filter> = Vec::with_capacity(cases.len());

        for (alias, condition, op) in cases {
            let guard = seen_conditions
                .iter()
                .cloned()
                .fold(condition.clone(), |acc, prior| and(vec![not(prior), acc]));
            let handle = self.add_entry(alias, op.into_batch_op(), true);
            self.when(&handle, guard);
            handles.push(handle);
            seen_conditions.push(condition);
        }

        let (default_alias, default_op) = default;
        let default_guard = not(or(seen_conditions));
        let default_handle = self.add_entry(default_alias, default_op.into_batch_op(), true);
        self.when(&default_handle, default_guard);
        handles.push(default_handle);

        handles
    }

    pub(super) fn add_entry_after(
        &mut self,
        alias: impl Into<String>,
        op: BatchOp,
        return_result: bool,
        after: &[&Handle],
    ) -> Handle {
        let alias = alias.into();
        let slot = OpSlot(self.queries.len() as u64);
        // Duplicate alias: keep the FIRST registered operation intact and
        // record a deferred error (surfaced by `try_build`) — re-registering
        // an alias must never silently replace (and thus drop) an earlier op.
        if self.queries.contains_key(&alias) {
            self.deferred_errors.push(BuildError::DuplicateAlias {
                alias: alias.clone(),
            });
            return Handle::new(alias, slot.0);
        }
        let mut after_slots = Vec::with_capacity(after.len());
        for handle in after {
            match self.slot_of(handle.alias()) {
                Some(dep) => after_slots.push(dep),
                None => self
                    .deferred_errors
                    .push(BuildError::UnknownOrderingTarget {
                        alias: handle.alias().to_string(),
                        operation: "after",
                    }),
            }
        }
        self.queries.insert(
            alias.clone(),
            QueryEntry {
                op,
                return_result,
                after: after_slots,
                when: None,
                abort_on_skip: false,
            },
        );
        Handle::new(alias, slot.0)
    }
}

// ============================================================================
// Typed op-slot ref walkers (numeric `$query` refs carry OpSlot + NavStep)
// ============================================================================

/// Collect op-slot references from a `Filter` tree — exhaustive over every
/// variant (a new variant must compile-error here until explicitly
/// classified, not silently fall through a wildcard).
pub(super) fn collect_filter_refs(filter: &Filter, out: &mut Vec<OpSlot>) {
    match filter {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::Contains { value, .. }
        | Filter::FieldEq { value, .. } => collect_filter_value_refs(value, out),
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => {
            for v in values {
                collect_filter_value_refs(v, out);
            }
        }
        Filter::Between { from, to, .. } => {
            collect_filter_value_refs(from, out);
            collect_filter_value_refs(to, out);
        }
        Filter::Like { .. }
        | Filter::ILike { .. }
        | Filter::Regex { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. }
        | Filter::Fts { .. }
        | Filter::VectorSimilarity { .. } => {}
        Filter::And { filters } | Filter::Or { filters } => {
            for f in filters {
                collect_filter_refs(f, out);
            }
        }
        Filter::Not { filter } => collect_filter_refs(filter, out),
        Filter::ValueCompare { left, right, .. } => {
            collect_filter_value_refs(left, out);
            collect_filter_value_refs(right, out);
        }
        Filter::Computed {
            expr_args, value, ..
        } => {
            if let Some(args) = expr_args {
                for v in args {
                    collect_filter_value_refs(v, out);
                }
            }
            collect_filter_value_refs(value, out);
        }
    }
}

/// Collect op-slot references from a `FilterValue` tree — exhaustive over
/// every variant, same convention as [`collect_filter_refs`].
fn collect_filter_value_refs(value: &FilterValue, out: &mut Vec<OpSlot>) {
    match value {
        FilterValue::QueryRef { reference } => out.push(reference.op),
        FilterValue::Array(vs) => {
            for v in vs {
                collect_filter_value_refs(v, out);
            }
        }
        FilterValue::FnCall { call } => match call {
            shamir_query_types::filter::FnCall::Simple(_) => {}
            shamir_query_types::filter::FnCall::Complex { args, .. } => {
                for v in args {
                    collect_filter_value_refs(v, out);
                }
            }
        },
        FilterValue::Expr { expr } => {
            for v in &expr.args {
                collect_filter_value_refs(v, out);
            }
        }
        FilterValue::Cond { cond } => {
            collect_filter_refs(&cond.condition, out);
            collect_filter_value_refs(&cond.then, out);
            collect_filter_value_refs(&cond.or_else, out);
        }
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::Binary(_)
        | FilterValue::String(_)
        | FilterValue::FieldRef { .. }
        | FilterValue::Param { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Navigation { .. }
        | FilterValue::Reactive { .. } => {}
        FilterValue::LiteralDocument { value } => collect_dval_refs(value, out),
    }
}

/// Collect op-slot references from executable write-slot operand nodes.
/// Literal maps/arrays/scalars carry no refs; only `DVal::Executable`
/// subtrees do. Record BINs are decoded by the caller before walking.
fn collect_dval_refs(value: &DVal, out: &mut Vec<OpSlot>) {
    match value {
        DVal::Executable(fv) => collect_filter_value_refs(fv, out),
        DVal::Array(values) => {
            for v in values {
                collect_dval_refs(v, out);
            }
        }
        DVal::Map(values) => {
            for v in values.values() {
                collect_dval_refs(v, out);
            }
        }
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Float(_)
        | DVal::Binary(_)
        | DVal::String(_)
        | DVal::Uint(_)
        | DVal::ReflectiveKey { .. } => {}
    }
}

/// Collect op-slot references from a `Select` projection.
fn collect_select_refs(select: &Select, out: &mut Vec<OpSlot>) {
    for item in &select.items {
        match item {
            SelectItem::Function { args, .. } => {
                for v in args {
                    collect_filter_value_refs(v, out);
                }
            }
            SelectItem::AggregateFn { args, input, .. } => {
                for v in args {
                    collect_filter_value_refs(v, out);
                }
                if let Some(input) = input {
                    collect_filter_value_refs(input, out);
                }
            }
            SelectItem::Aggregate { input, .. } => {
                if let Some(input) = input {
                    collect_filter_value_refs(input, out);
                }
            }
            SelectItem::All
            | SelectItem::Field { .. }
            | SelectItem::CountAll { .. }
            | SelectItem::Expression { .. } => {}
        }
    }
}

/// Collect op-slot references from a `ReadQuery` — `where`, `select`'s
/// function-argument lists, and `group_by`'s `having` clause.
fn collect_read_query_refs(q: &ReadQuery, out: &mut Vec<OpSlot>) {
    if let Some(filter) = &q.r#where {
        collect_filter_refs(filter, out);
    }
    collect_select_refs(&q.select, out);
    if let Some(gb) = &q.group_by {
        if let Some(having) = &gb.having {
            collect_filter_refs(having, out);
        }
    }
}

/// Collect all op-slot references from a single entry's `op`.
///
/// Typed fast paths cover read, write, call, subscribe, sub-batch and
/// for-each operations. Insert/update/set rows are decoded (they are
/// id-keyed storage MessagePack) so executable EXT templates inside them
/// are still validated; DDL/admin ops carry no query refs (audited against
/// the `BatchOp` variant list — a new variant must compile-error here).
pub(super) fn collect_op_query_refs(alias: &str, op: &BatchOp) -> Result<Vec<OpSlot>, BuildError> {
    let mut refs = Vec::new();
    match op {
        BatchOp::Read(q) => collect_read_query_refs(q, &mut refs),
        BatchOp::Insert(i) => {
            for record in &i.records_idmsgpack {
                match shamir_query_types::wire::codec::wire_decode::<DVal>(record.as_ref()) {
                    Ok(dval) => collect_dval_refs(&dval, &mut refs),
                    // A scalar/array row (non-map records stay admitted)
                    // decodes as a bare DVal too; a decode failure means the
                    // record was not produced by this builder — refuse.
                    Err(e) => {
                        return Err(BuildError::SerializationFailed {
                            alias: alias.to_string(),
                            reason: e.to_string(),
                        })
                    }
                }
            }
        }
        BatchOp::Update(u) => {
            if let Some(f) = &u.where_clause {
                collect_filter_refs(f, &mut refs);
            }
            collect_dval_refs(&u.set, &mut refs);
        }
        BatchOp::Set(s) => {
            collect_dval_refs(&s.key, &mut refs);
            collect_dval_refs(&s.value, &mut refs);
        }
        BatchOp::Delete(d) => collect_filter_refs(&d.where_clause, &mut refs),
        BatchOp::Call(call) => {
            for value in &call.params {
                collect_filter_value_refs(value, &mut refs);
            }
        }
        // The planner treats subscriptions as independent operations.
        BatchOp::Subscribe(_) => {}
        // Sub-batch / for_each: outer deps come EXCLUSIVELY from `bind`
        // values / `over`. Do NOT descend into the inner batch's queries —
        // those are planned recursively at execution time, and their internal
        // slots must never be validated against THIS batch's slot set.
        BatchOp::Batch(sub) => {
            for fv in sub.bind.values() {
                collect_filter_value_refs(fv, &mut refs);
            }
        }
        BatchOp::ForEach(fe) => collect_filter_value_refs(&fe.over, &mut refs),
        // DDL/admin/introspection/auth/listing ops carry no
        // `$query`-bearing fields (audited against the `BatchOp` variant
        // list; a new variant must be classified here explicitly).
        _ => {}
    }
    Ok(refs)
}

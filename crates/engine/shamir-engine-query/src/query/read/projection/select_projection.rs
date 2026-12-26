//! Pre-resolved SELECT projection — avoids re-interning paths per record.

use std::sync::Arc;

use crate::query::filter::eval::resolve_filter_query;
use crate::query::filter::{
    prescan_cond_cache, prescan_field_path_cache, prescan_query_ref_cache, CondCache,
    FieldPathCache, FilterContext, FilterValue, FnCall, Producers, QueryRefCache,
};
use crate::query::read::aggregation::group_projection::path_spellings;
use crate::query::read::{AggregateField, QueryResult, Select, SelectItem};
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::{FieldTarget, OpSlot, OutputSlot};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::codecs::interned::inner_value_to_query_value;
use shamir_types::codecs::CodecError;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::RecordRef;
use shamir_types::types::common::{new_map_wc, TMap};
use shamir_types::types::value::QueryValue;

/// Pre-resolved select projection info (avoids re-interning paths per record).
///
/// Output keys (alias or last path segment) are pre-allocated as
/// `String` at compile time — `project_value()` clones them per record
/// instead of paying `to_string()` for each field on each row.
pub struct SelectProjection {
    /// true → just convert whole record to QueryValue
    pub(in crate::query::read) is_all: bool,
    /// (interned_path, pre-built output key). F10: path segments are stored
    /// as `InternerKey` (not raw `u64`) so `project_value` can pass the path
    /// straight to `RecordRef::materialize_at` without re-wrapping each
    /// segment per record.
    pub(in crate::query::read) fields: Vec<(Option<Vec<InternerKey>>, OutputSlot, String)>,
    /// Scalar-function projections: (output slot, output key, FnCall-shaped
    /// FilterValue).
    /// Evaluated per record via `resolve_filter_value`, reusing the filter
    /// value model (`$ref` / literals / nested `$fn`).
    pub(in crate::query::read) funcs: Vec<(OutputSlot, String, FilterValue)>,
    /// Execution-local resolved references and parameter bindings, keyed by
    /// the typed operation/binding slots.
    pub(in crate::query::read) resolved_refs: TMap<OpSlot, QueryResult>,
    pub(in crate::query::read) params: TMap<u64, QueryValue>,
    /// Dictionaries of the referenced results.
    pub(in crate::query::read) producers: Option<Arc<Producers>>,
    /// Derived output-column labels keyed by output slot (item ordinals) so
    /// ORDER BY / HAVING can resolve a visible `{0:Cₒ}` target against the
    /// projected rows. Labels are the existing defaults (last path segment
    /// spelling, `count`, function name, `expr`) — slot numbers are never
    /// invented as labels.
    pub(in crate::query::read) output_keys: TMap<u64, String>,
    /// Pre-compiled `$cond` condition cache (#643) — populated once in
    /// `new()` by pre-scanning every `FilterValue` in `funcs` for nested
    /// `Cond` nodes. `project_value` threads this into the per-record
    /// `FilterContext` so `resolve_filter_query`'s `Cond` arm reuses the
    /// compiled `FilterNode` instead of recompiling `cond.condition` on
    /// every record. The cache key is derived from `cond.condition`'s
    /// content (see `cond_cache.rs`'s doc), so it stays correct regardless
    /// of `funcs`'s address — `SelectProjection` is still built once per
    /// query and this cache is scoped to its lifetime.
    pub(in crate::query::read) funcs_cond_cache: CondCache,
    /// Pre-interned `FieldRef` path cache (F1) — populated once in `new()`
    /// by pre-scanning the same `funcs` tree for nested `FieldRef` nodes
    /// (e.g. `SELECT upper(name)`'s `$ref name`). `project_value` threads
    /// this into the per-record `FilterContext` so `resolve_filter_query`'s
    /// `FieldRef` arm reuses the interned `SmallVec<InternerKey>` instead
    /// of re-allocating a `Vec<u64>` + re-issuing a per-segment `Interner::
    /// get_ind` lookup on every record. Content-keyed like
    /// `funcs_cond_cache` (see `field_path_cache.rs`'s doc).
    pub(in crate::query::read) funcs_field_path_cache: FieldPathCache,
    /// Lazily-populated `$query`/`QueryRef` resolution cache (F2) — slots
    /// RESERVED once in `new()` by pre-scanning the same `funcs` tree for
    /// nested `QueryRef` nodes (e.g. `SELECT upper(@q.id)`'s `$query` ref);
    /// the VALUE is filled lazily on the first `project_value` call that
    /// hits each node (via `OnceLock::get_or_init`), because the resolved
    /// value depends on `resolved_refs` runtime scan data that does NOT
    /// exist at `new()` time — unlike `funcs_field_path_cache`/
    /// `funcs_cond_cache` (eagerly populated). `project_value` threads this
    /// into the per-record `FilterContext` so `resolve_filter_query`'s
    /// `QueryRef` arm reuses the cached `Option<QueryValue>` instead of
    /// re-parsing the path string + re-walking the referenced `QueryResult`
    /// on every record. Content-keyed like `funcs_cond_cache` (see
    /// `query_ref_cache.rs`'s doc).
    pub(in crate::query::read) funcs_query_ref_cache: QueryRefCache,
    /// Scalar resolver (user + builtin layers) for `$fn` projections.
    /// Stored once in `new()`, cloned per-record into the `FilterContext`
    /// (cheap — `ScalarResolver` wraps an `Arc`).
    pub(in crate::query::read) scalars: ScalarResolver,
    pub(in crate::query::read) interner_overlay:
        Option<Arc<shamir_collections::TFxMap<u64, String>>>,
    pub(in crate::query::read) interner_overlay_ids:
        Option<Arc<shamir_collections::TFxMap<String, u64>>>,
}

/// The per-item metadata [`SelectProjection::new_with_context`] derives
/// before any condition prescan.
struct ProjectionItems {
    is_all: bool,
    fields: Vec<(Option<Vec<InternerKey>>, OutputSlot, String)>,
    funcs: Vec<(OutputSlot, String, FilterValue)>,
    output_keys: TMap<u64, String>,
}

/// Everything `SelectProjection::new_with_context` derives from the select
/// items BEFORE any condition prescan: the `*`-combination validation,
/// per-item labels and `FilterValue`s, the slot→label map, and the
/// duplicate-slot check. Building the `FilterValue`s compiles nothing —
/// the prescan (the only compilation step) stays with the caller, so the
/// keys-only metadata path ([`select_output_keys_only`]) reuses this
/// without compiling anything (#2599).
fn project_select_items(
    select: &Select,
    interner: &Interner,
    ctx: Option<&FilterContext<'_>>,
) -> DbResult<ProjectionItems> {
    let has_all = select.items.iter().any(|i| matches!(i, SelectItem::All));
    if has_all && select.items.len() > 1 {
        return Err(shamir_storage::error::DbError::Validation(format!(
            "SELECT * cannot be combined with other projected columns or expressions \
             (found {} additional item(s) alongside '*') — '*' has no defined merge \
             semantics with named columns. Select only '*' for the whole record, or \
             remove '*' and list the specific columns/expressions you want.",
            select.items.len() - 1
        )));
    }
    let is_all = select.items.is_empty() || has_all;
    if is_all {
        return Ok(ProjectionItems {
            is_all: true,
            fields: Vec::new(),
            funcs: Vec::new(),
            output_keys: new_map_wc(0),
        });
    }
    let interner_overlay = ctx.and_then(|ctx| ctx.interner_overlay.clone());
    let mut fields = Vec::new();
    let mut funcs = Vec::new();
    let mut output_keys: TMap<u64, String> = new_map_wc(select.items.len());
    for item in &select.items {
        match item {
            SelectItem::Field {
                path,
                alias: alias_slot,
            } => {
                // F10: convert raw `u64` IDs to `InternerKey` ONCE at
                // projection-build time so `project_value` avoids
                // re-wrapping every segment per record.
                // ID-native: source paths map straight onto lens
                // keys; output labels derive from the registered
                // spelling of the last path segment (never the slot
                // number). Output-slot and record-identity targets
                // are not addressable as a plain field source.
                let interned = match path {
                    FieldTarget::Source(path) => Some(
                        path.segments()
                            .iter()
                            .map(|&id| InternerKey::new(id.get()))
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                };
                let key = field_source_label(interner, interner_overlay.as_deref(), path)?;
                fields.push((interned, *alias_slot, key.clone()));
                // `alias` is a required `OutputSlot` (item ordinal on
                // the wire); the derived label is presentation-only.
                output_keys.insert(alias_slot.0, key.clone());
            }
            SelectItem::Function {
                name,
                args,
                alias: alias_slot,
            } => {
                let key = name.clone();
                let fv = FilterValue::FnCall {
                    call: FnCall::complex(name.clone(), args.clone()),
                };
                output_keys.insert(alias_slot.0, key.clone());
                funcs.push((*alias_slot, key, fv));
            }
            SelectItem::Expression {
                expr,
                alias: alias_slot,
            } => {
                // #1024: computed SELECT expressions are translated
                // into the equivalent `FilterValue::Expr` tree
                // (`SelectExpr::to_filter_value`) and pushed into the
                // SAME `funcs` vec `SelectItem::Function` populates —
                // reusing 100% of the existing, already-tested
                // arithmetic/field-resolution evaluation logic
                // (`resolve_filter_query`) instead of a bespoke
                // evaluator. `SelectExpr` has no natural "name" like
                // `Function`'s `name` field, so the no-alias default
                // key is the literal `"expr"` — mirrors the wire
                // item's own `#[serde(rename = "expr")]` tag
                // (`SelectItem::Expression`, `read/select.rs`).
                let key = "expr".to_string();
                output_keys.insert(alias_slot.0, key.clone());
                funcs.push((*alias_slot, key, expr.to_filter_value()));
            }
            // Aggregate / count items never project per record (the
            // aggregate fold builds their values), but their derived
            // output labels belong in the slot→label map so the
            // numeric row contract (§6/§14) and ORDER BY / HAVING
            // slot resolution see them like any other select item.
            SelectItem::CountAll { alias: alias_slot } => {
                output_keys.insert(alias_slot.0, "count".to_string());
            }
            SelectItem::Aggregate {
                func,
                field,
                alias: alias_slot,
                ..
            } => {
                let key = match field {
                    AggregateField::Field(f) => format!(
                        "{:?}_{}",
                        func,
                        path_spellings(interner, interner_overlay.as_deref(), f)?
                    )
                    .to_lowercase(),
                    AggregateField::All => format!("{:?}", func).to_lowercase(),
                };
                output_keys.insert(alias_slot.0, key);
            }
            SelectItem::AggregateFn {
                name,
                field,
                alias: alias_slot,
                ..
            } => {
                let key = match field {
                    AggregateField::Field(f) => format!(
                        "{}_{}",
                        name,
                        path_spellings(interner, interner_overlay.as_deref(), f)?
                    ),
                    AggregateField::All => name.clone(),
                };
                output_keys.insert(alias_slot.0, key);
            }
            _ => {}
        }
    }

    // Output identity is the numeric slot, not the derived label:
    // two items (e.g. two unaliased expressions) may share the default
    // label text while occupying distinct slots, and both must
    // project. Only a genuinely duplicated slot is a plan error.
    let mut seen_slots = shamir_types::types::common::new_set_wc(fields.len() + funcs.len());
    let field_slots = fields.iter().map(|(_, slot, _)| slot);
    let func_slots = funcs.iter().map(|(slot, _, _)| slot);
    for slot in field_slots.chain(func_slots) {
        if !seen_slots.insert(slot.0) {
            return Err(shamir_storage::error::DbError::Validation(format!(
                "SELECT projection declares output slot {} more than once",
                slot.0
            )));
        }
    }

    Ok(ProjectionItems {
        is_all: false,
        fields,
        funcs,
        output_keys,
    })
}

/// Slot → derived output label for one select, WITHOUT building the
/// projection: no `FilterValue` is prescanned and no condition compiles
/// (#2599). The `*`-combination and duplicate-slot validations run exactly
/// as in [`SelectProjection::new_with_context`], so a refused select stays
/// refused; `SELECT *` (and an empty select) yield an empty map, exactly
/// like the projection's own output keys.
pub fn select_output_keys_only(
    select: &Select,
    interner: &Interner,
    ctx: Option<&FilterContext<'_>>,
) -> DbResult<TMap<u64, String>> {
    Ok(project_select_items(select, interner, ctx)?.output_keys)
}

impl SelectProjection {
    /// Build a reusable projection from a Select + Interner.
    ///
    /// #1024 (follow-up to F-26 / #819): `SelectItem::Expression` (computed
    /// SELECT expressions) is evaluated by translating its `SelectExpr` tree
    /// into the equivalent `FilterValue::Expr` shape
    /// (`SelectExpr::to_filter_value`) and feeding it into the SAME `funcs`
    /// vec `SelectItem::Function` already populates — this is the single
    /// production choke point every read plan (full scan, index2, temporal,
    /// cursor) funnels through, so every entry point gets the same
    /// evaluation, including a `Select` built directly by Rust code that
    /// bypasses the wire parser.
    pub fn new(select: &Select, interner: &Interner, scalars: ScalarResolver) -> DbResult<Self> {
        Self::new_with_context(select, interner, scalars, None)
    }

    pub fn new_with_context(
        select: &Select,
        interner: &Interner,
        scalars: ScalarResolver,
        ctx: Option<&FilterContext<'_>>,
    ) -> DbResult<Self> {
        // #1069 Defect 1: `SELECT *` combined with other projected items used
        // to silently drop the extras — `is_all` went true the moment ANY
        // item was `All`, and the branch below then discarded `fields`/
        // `funcs` wholesale, so `[All, Expression(price * qty AS total)]`
        // returned just the raw record with `total` gone, no error. `*` has
        // no defined merge semantics with named/computed columns (does it
        // mean "the whole record plus these", nested or flattened?), so —
        // mirroring F-26 (#819)'s precedent of rejecting an ambiguous/
        // unsupported SELECT shape outright instead of guessing — this is a
        // validation error, not a best-effort merge.
        let interner_overlay = ctx.and_then(|ctx| ctx.interner_overlay.clone());
        let interner_overlay_ids = ctx.and_then(|ctx| ctx.interner_overlay_ids.clone());
        // Per-item derivation, validations included (see
        // [`project_select_items`]); the prescan below is the only step
        // that compiles, so a keys-only caller can reuse the same metadata
        // without compiling anything (#2599).
        let ProjectionItems {
            is_all,
            fields,
            funcs,
            output_keys,
        } = project_select_items(select, interner, ctx)?;

        // #643 / F1 / F2: pre-scan every projected FilterValue once (at
        // query-compile time, NOT per record) for nested `$cond` conditions
        // (compiled into `funcs_cond_cache`), nested `FieldRef` paths
        // (interned into `funcs_field_path_cache`), and nested `QueryRef`
        // nodes (`OnceLock` slots RESERVED into `funcs_query_ref_cache` —
        // values filled lazily per scan, since they depend on `resolved_refs`
        // runtime data not available here). `project_value` reuses all three
        // caches for every record instead of re-running `compile_filter` /
        // `intern_field_path` / path-parsing per row per node.
        let mut funcs_cond_cache = CondCache::new();
        let funcs_field_path_cache: FieldPathCache = if interner_overlay.is_none() {
            let mut cache = shamir_types::types::common::new_map();
            for (_, _, fv) in &funcs {
                prescan_field_path_cache(fv, interner, &mut cache);
            }
            cache
        } else {
            shamir_types::types::common::new_map()
        };
        let mut funcs_query_ref_cache: QueryRefCache = shamir_types::types::common::new_map();
        for (_, _, fv) in &funcs {
            prescan_cond_cache(fv, interner, &mut funcs_cond_cache);
            prescan_query_ref_cache(fv, &mut funcs_query_ref_cache);
        }

        let mut projection = Self {
            is_all,
            fields,
            funcs,
            resolved_refs: new_map_wc(0),
            params: new_map_wc(0),
            producers: None,
            output_keys,
            funcs_cond_cache,
            funcs_field_path_cache,
            funcs_query_ref_cache,
            scalars,
            interner_overlay,
            interner_overlay_ids,
        };
        if let Some(ctx) = ctx {
            projection.resolved_refs = ctx.resolved_refs.clone();
            projection.params = ctx.params.clone();
            projection.producers = ctx.producers.clone();
            projection.scalars = ctx.scalars.clone();
            for cell in projection.funcs_query_ref_cache.values_mut() {
                *cell = std::sync::OnceLock::new();
            }
        }
        Ok(projection)
    }

    /// Bind this fresh projection to one execution. Owned snapshots cannot
    /// borrow a previous ForEach iteration; reset lazy cells on rebinding.
    pub(crate) fn with_context(mut self, ctx: &FilterContext<'_>) -> Self {
        self.resolved_refs = ctx.resolved_refs.clone();
        self.params = ctx.params.clone();
        self.producers = ctx.producers.clone();
        self.scalars = ctx.scalars.clone();
        // Output-slot labels are PROJECTION-OWNED (derived once in `new` from
        // this projection's declared items). Rebinding to an execution
        // context must not replace them with the context's (possibly empty)
        // label map — a default SELECT context carries no labels and would
        // silently produce an empty-label projection.
        self.interner_overlay = ctx.interner_overlay.clone();
        self.interner_overlay_ids = ctx.interner_overlay_ids.clone();
        for cell in self.funcs_query_ref_cache.values_mut() {
            *cell = std::sync::OnceLock::new();
        }
        self
    }

    /// Project a single record to QueryValue.
    ///
    /// Mirrors the deleted `project` exactly — same branching, same field/func
    /// handling — but builds a `QueryValue` (string-keyed) map.
    fn resolve_interner_name(
        interner: &Interner,
        overlay: &shamir_collections::TFxMap<u64, String>,
        id: u64,
    ) -> Option<String> {
        if id >= shamir_tx::OVERLAY_ID_BASE {
            return overlay.get(&id).cloned();
        }
        interner
            .get_str(&InternerKey::new(id))
            .map(|name| name.to_string())
    }

    /// Derived output-slot labels for ORDER BY / HAVING slot resolution.
    pub fn output_keys(&self) -> &TMap<u64, String> {
        &self.output_keys
    }

    /// Resolve a visible output slot to its derived label (presentation).
    pub fn output_label(&self, slot: OutputSlot) -> Option<&String> {
        self.output_keys.get(&slot.0)
    }

    pub fn project_value(
        &self,
        record: &(impl RecordRef + ?Sized),
        interner: &Interner,
    ) -> Result<QueryValue, CodecError> {
        self.project_value_with_producer(record, interner, None)
    }

    /// [`Self::project_value`] with the PRODUCER repo's dictionary for `$query`
    /// document resolution: document refs inside SELECT functions resolve
    /// their `FieldId` keys through the producer interner (§C) instead of the
    /// consumer one. `None` means producer == consumer.
    pub fn project_value_with_producer(
        &self,
        record: &(impl RecordRef + ?Sized),
        interner: &Interner,
        producer_interner: Option<&Interner>,
    ) -> Result<QueryValue, CodecError> {
        if self.is_all {
            if let Some(overlay) = &self.interner_overlay {
                let mut inner = shamir_types::types::common::new_map_wc(0);
                record.for_each_field(&mut |key, value| {
                    inner.insert(key, value);
                });
                return shamir_types::codecs::interned::inner_value_to_query_value_with(
                    &shamir_types::types::value::InnerValue::Map(inner),
                    &|id| {
                        if id >= shamir_tx::OVERLAY_ID_BASE {
                            overlay.get(&id).cloned()
                        } else {
                            interner
                                .get_str(&InternerKey::new(id))
                                .map(|name| name.to_string())
                        }
                    },
                );
            }
            return record.to_query_value(interner);
        }
        if self.fields.is_empty() && self.funcs.is_empty() {
            return Ok(QueryValue::Map(shamir_types::types::common::new_map_wc(0)));
        }
        let slots = self.project_slots_with_producer(record, interner, producer_interner)?;
        // The string map is derived from the slot-keyed projection: if two
        // output slots share a derived label (e.g. two unaliased `expr`
        // items), the label-keyed `QueryValue::Map` cannot represent both —
        // silently collapsing them would lose an output value and let ORDER
        // BY / HAVING sort both by one. Refuse with a typed error instead;
        // slot-native consumers use `project_slots`.
        for (slot, key) in &self.output_keys {
            for (other_slot, other_key) in &self.output_keys {
                if other_slot < slot && other_key == key {
                    return Err(CodecError::Encode(format!(
                        "SELECT projection output slots {} and {} share the derived label {:?}; \
                         the string-keyed output cannot represent both — use distinct aliases",
                        other_slot, slot, key
                    )));
                }
            }
        }
        let mut obj = shamir_types::types::common::new_map_wc(slots.len());
        for (slot, key) in &self.output_keys {
            if let Some(val) = slots.get(slot) {
                obj.insert(key.clone(), val.clone());
            }
        }
        Ok(QueryValue::Map(obj))
    }

    /// Slot-native projection: evaluate every declared output slot for one
    /// record, keyed by its numeric `OutputSlot` (never by label text).
    ///
    /// This is the slot-preserving representation the label-keyed
    /// `project_value` row is derived from: two slots that share a derived
    /// default label (e.g. two unaliased expressions) both keep their own
    /// value here, and ORDER BY / HAVING slot resolution consumes slot keys
    /// directly rather than searching row labels.
    #[cfg(test)]
    pub(in crate::query::read) fn project_slots(
        &self,
        record: &(impl RecordRef + ?Sized),
        interner: &Interner,
    ) -> Result<TMap<u64, QueryValue>, CodecError> {
        self.project_slots_with_producer(record, interner, None)
    }

    /// `project_slots` with a producer dictionary (see
    /// [`Self::project_value_with_producer`]).
    pub(in crate::query::read) fn project_slots_with_producer(
        &self,
        record: &(impl RecordRef + ?Sized),
        interner: &Interner,
        producer_interner: Option<&Interner>,
    ) -> Result<TMap<u64, QueryValue>, CodecError> {
        let mut slots: TMap<u64, QueryValue> =
            shamir_types::types::common::new_map_wc(self.fields.len() + self.funcs.len());
        for (interned_path, slot, _) in &self.fields {
            // F10: `interned_path` is already `&Vec<InternerKey>` — pass
            // directly to `materialize_at` (no per-row `SmallVec` rebuild).
            let val = match interned_path
                .as_ref()
                .and_then(|path| record.materialize_at(path))
            {
                Some(value) => {
                    if let Some(overlay) = &self.interner_overlay {
                        shamir_types::codecs::interned::inner_value_to_query_value_with(
                            &value,
                            &|id| Self::resolve_interner_name(interner, overlay, id),
                        )?
                    } else {
                        inner_value_to_query_value(&value, interner)?
                    }
                }
                None => QueryValue::Null,
            };
            slots.insert(slot.0, val);
        }
        if !self.funcs.is_empty() {
            let ctx = FilterContext::new(interner, &self.resolved_refs)
                .with_params(&self.params)
                .with_output_keys(&self.output_keys)
                .with_scalars(self.scalars.clone())
                .with_producer_interner(producer_interner)
                .with_producers(self.producers.clone())
                .with_overlay_snapshot(self.interner_overlay.clone())
                .with_overlay_ids_snapshot(self.interner_overlay_ids.clone())
                .with_cond_cache(&self.funcs_cond_cache)
                .with_field_path_cache(&self.funcs_field_path_cache)
                .with_query_ref_cache(&self.funcs_query_ref_cache);
            for (slot, _, fv) in &self.funcs {
                // #1069 Defect 3 — DOCUMENTED, DELIBERATE alpha-scope
                // decision (not an accidental fallthrough): `resolve_filter_query`
                // returns `Option<QueryValue>` by design, and folds EVERY
                // failure class into `None` uniformly across the WHOLE filter
                // evaluator — unresolvable field/query refs, unknown/erroring
                // scalar functions (`ctx.scalars.call(..).ok()` in
                // `resolve.rs`'s `FnCall` arm), division-by-zero and integer
                // overflow (`resolve.rs`'s `FilterExprOp::Div`/`Mod`/checked-
                // arithmetic arms), and arity/type mismatches. This is the
                // SAME "silent-miss" semantics WHERE/`when`/`for_each` already
                // rely on (see `resolve.rs`'s `Cond` arm doc, "Silent-miss
                // inheritance"), not something specific to SELECT projection.
                // A "strict mode" that surfaces WASM-trap/scalar errors
                // distinctly from ordinary null-propagation (division by
                // zero, missing field) would require giving
                // `resolve_filter_query` a typed `Result` return —a
                // cross-cutting change to the shared evaluator affecting
                // WHERE/`when`/`for_each` as much as SELECT, not a
                // projection-local fix, and out of scope for this task's
                // single-context slice. Until that redesign lands, SELECT
                // projection maps `None` to `QueryValue::Null` as its
                // documented, intentional behavior — division by zero, a
                // missing field, and an erroring scalar function are all
                // indistinguishable `Null` in the output today, by design,
                // not by accident.
                let val = resolve_filter_query(fv, record, &ctx).unwrap_or(QueryValue::Null);
                slots.insert(slot.0, val);
            }
        }
        Ok(slots)
    }
}

/// Derive a plain field select item's display label: the registered spelling
/// of the last path segment. Overlay-only (transaction-local, unpublished)
/// field ids (`>= OVERLAY_ID_BASE`) resolve through the transaction overlay
/// snapshot, never through the base interner and never by publishing a new
/// base-interner entry. Output-slot and record-identity targets are not
/// addressable as a plain field source and are refused here.
fn field_source_label(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    target: &FieldTarget,
) -> DbResult<String> {
    match target {
        FieldTarget::Source(path) => path
            .segments()
            .last()
            .and_then(|&id| {
                if id.get() >= shamir_tx::OVERLAY_ID_BASE {
                    overlay.and_then(|o| o.get(&id.get()).cloned())
                } else {
                    interner
                        .get_str(&InternerKey::new(id.get()))
                        .map(|spelling| spelling.to_string())
                }
            })
            .ok_or_else(|| DbError::Validation("field_not_registered".into())),
        _ => Err(DbError::Validation("field_target_not_addressable".into())),
    }
}

//! FilterContext — evaluation context for filter callbacks.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::batch::{BatchLimits, VisibilityWait};
use shamir_query_types::read::OpSlot;
use shamir_storage::error::DbError;
use shamir_tx::{CancelHandle, OVERLAY_ID_BASE};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::query::filter::caches::cond_cache::{new_local_cond_cache, CondCache, LocalCondCache};
use crate::query::filter::caches::field_path_cache::FieldPathCache;
use crate::query::filter::caches::query_ref_cache::QueryRefCache;
use crate::query::filter::read_budget::{ReadByteMeter, ReadVisibilityScope};
use crate::query::filter::row_versions::RowVersions;
use crate::query::filter::{Names, Producers};
use crate::query::read::QueryResult;

/// Context passed to filter callbacks during evaluation.
///
/// Contains the interner for resolving field paths,
/// a map of resolved query results for QueryRef support,
/// and the scalar function resolver used to evaluate `FilterValue::FnCall`
/// nodes.
///
/// **No `actor` field, deliberately (#1199).** A prior `actor: Actor`
/// field defaulted to `Actor::System` in [`new`](Self::new) and was set via
/// a `with_actor` builder — but nothing in filter evaluation ever READ it
/// (verified: no `ctx.actor` reference anywhere in `query/filter/`,
/// `query/read/`, or `shamir-funclib`), so it was a pure write-only
/// landmine: any future feature that reads it (row-level security keyed
/// on actor, a `current_user()` scalar) would silently see `Actor::System`
/// on every call site that forgot to set it explicitly. Removing the field
/// entirely (rather than keeping the default) closes that class of bug
/// structurally — there is nothing left to forget. If/when a real reader
/// is added, thread `actor: Actor` through as a REQUIRED parameter of
/// [`new`](Self::new), not a builder-default.
///
/// `params` is the injected sub-batch parameter scope — populated when
/// this context belongs to a nested `BatchOp::Batch` execution. At the
/// top level it is an empty shared map (zero allocation on the common
/// path). Used to resolve `FilterValue::Param { slot }` references.
pub struct FilterContext<'a> {
    pub(crate) read_visibility_budget: Option<Duration>,
    pub(crate) read_visibility_scope: Option<&'a dyn ReadVisibilityScope>,
    pub row_byte_meter: Option<&'a dyn ReadByteMeter>,
    /// Set while a read that reports versions runs.
    pub row_versions: Option<&'a RowVersions<'a>>,
    max_accumulator_bytes: Option<usize>,
    /// Interner for resolving field paths. `pub(crate)`, not `pub` (S5c-X
    /// Round 7): the `Interner` is interior-mutable (`touch_ind`), so a
    /// `pub` field would let read-view holders mutate through it.
    /// shamir-engine reads it only through `predicate_to_index_range_in_ctx`; no accessor by design.
    pub(crate) interner: &'a Interner,
    /// Dictionary of the PRODUCER repo referenced by `$query` results, when
    /// it differs from the consumer interner above. Document refs resolve
    /// their `FieldId` map keys through the producer dictionary (the IDs
    /// belong to the producer's scope, §C); the string-keyed presentation map
    /// keyed by equal registered spellings is the validated destination
    /// mapping. `None` (default) means producer == consumer; the batch
    /// executor injects the producing repo's interner via
    /// [`with_producer_interner`](Self::with_producer_interner).
    pub producer_interner: Option<&'a Interner>,
    /// Dictionaries of the repositories that produced `resolved_refs`, by
    /// operation slot; consulted before `producer_interner`.
    pub(crate) producers: Option<Arc<Producers>>,
    /// O(1) reverse resolver snapshot for this transaction's overlay names.
    pub(crate) interner_overlay: Option<Arc<shamir_collections::TFxMap<u64, String>>>,
    pub interner_overlay_ids: Option<Arc<shamir_collections::TFxMap<String, u64>>>,
    /// Resolved batch query results, keyed by the referenced operation slot
    /// (`RefStep.op`). Query references are slot-native: there is no alias
    /// spelling anywhere on this path. Typed `OpSlot` key — callers pass
    /// their slot-keyed results map directly, no re-keying clone.
    pub resolved_refs: &'a TMap<OpSlot, QueryResult>,
    /// Derived output-column labels, keyed by output slot (`OutputSlot::get()`).
    /// Populated by projection build (SELECT/GROUP BY item ordinals) so HAVING
    /// and ORDER BY can resolve a visible output slot. WHERE never sees slots:
    /// this map stays empty there and `FieldTarget::Output` resolves to absent.
    pub output_keys: &'a TMap<u64, String>,
    /// Scalar function resolver for `FnCall` dispatch. Defaults to
    /// built-ins only ([`ScalarResolver::builtins_only`]); a per-DB
    /// resolver with user scalars is injected via [`with_scalars`](Self::with_scalars).
    pub scalars: ScalarResolver,
    /// Injected sub-batch parameters (`$param` bindings), keyed by binding
    /// slot (`BindingSlot::get()`). Empty at the top level; populated by the
    /// recursive sub-batch executor (P3).
    pub params: &'a TMap<u64, QueryValue>,
    /// Per-row output-slot values used by HAVING evaluation: the projected
    /// group row's slot → resolved value. Empty outside HAVING; filled per
    /// row by the grouped executor via [`with_slot_values`](Self::with_slot_values).
    pub slot_values: &'a TMap<u64, QueryValue>,
    /// Optional condition cache. Keys are content-derived to remain valid
    /// across independently allocated equivalent filters and cache lifetimes.
    pub cond_cache: Option<&'a CondCache>,
    /// Optional pre-interned `FieldRef` path cache (F1). Defaults to `None`
    /// — every EXISTING caller (WHERE, `when`, `for_each`'s `over`,
    /// write-value resolution) is completely unaffected: `resolve_filter_query`
    /// re-interns each `FieldRef`'s path via `intern_field_path` on every
    /// evaluation exactly as before. Only callers that build a
    /// [`FieldPathCache`] once (e.g. `SelectProjection::new`) and inject it
    /// via [`with_field_path_cache`](Self::with_field_path_cache) skip the
    /// per-row `Vec` alloc + per-segment `DashMap` lookup.
    pub field_path_cache: Option<&'a FieldPathCache>,
    /// Optional lazily-populated `$query`/`QueryRef` resolution cache (F2).
    /// Defaults to `None` — every EXISTING caller (WHERE, `when`, `for_each`'s
    /// `over`, write-value resolution) is completely unaffected:
    /// `resolve_filter_query` re-parses the `path` string and re-walks the
    /// referenced `QueryResult` on every `QueryRef` evaluation exactly as
    /// before. Only callers that build a [`QueryRefCache`] once (e.g.
    /// `SelectProjection::new`) and inject it via
    /// [`with_query_ref_cache`](Self::with_query_ref_cache) skip the per-row
    /// path parsing + Map/List navigation walk (the slot is filled lazily
    /// on the first row, since the resolved value depends on
    /// `resolved_refs`, which is not available at prescan time — unlike
    /// F1's eagerly-populated `FieldPathCache`).
    pub query_ref_cache: Option<&'a QueryRefCache>,
    /// Lazily-populated fallback `$cond` cache (group 13 Defect 1). Unlike
    /// `cond_cache` above (an eagerly pre-scanned, externally-owned cache
    /// only `SelectProjection::new` opts into today), this cache is owned
    /// BY the context itself, starts empty, and is populated on demand by
    /// `resolve_filter_query`'s `Cond` arm the first time it evaluates a
    /// given `$cond` against THIS context — then reused for every
    /// subsequent evaluation sharing this context (e.g. every row of one
    /// WHERE/HAVING scan, since the caller builds one `FilterContext` per
    /// query/op and reuses it across the whole row loop). This closes the
    /// gap `cond_cache` left open: WHERE, `when`, `for_each`'s `over`, and
    /// write-value resolution never call `with_cond_cache`, so before this
    /// field existed they recompiled `cond.condition` (e.g. re-running
    /// `Regex::new`) on every single evaluation.
    ///
    /// `LocalCondCache` (`scc::HashMap`), not `RefCell<CondCache>`: several
    /// batch-executor futures capture `&FilterContext` across an `.await`
    /// and are boxed as `Pin<Box<dyn Future<..> + Send>>`, which requires
    /// `FilterContext: Sync` (`&T: Send` needs `T: Sync`) —
    /// `std::cell::RefCell` is unconditionally `!Sync` and broke that bound
    /// the first time this was tried; `scc::HashMap` gives the same
    /// interior mutability while staying `Sync`. See `cond_cache.rs`'s
    /// `LocalCondCache` doc for the full story, and this module's tests for
    /// the reuse-across-rows proof.
    pub(crate) local_cond_cache: LocalCondCache,
}

/// A permanently empty params map, shared across all top-level contexts
/// so `FilterContext::new` never allocates.
fn empty_params() -> &'static TMap<u64, QueryValue> {
    static EMPTY: OnceLock<TMap<u64, QueryValue>> = OnceLock::new();
    EMPTY.get_or_init(shamir_types::types::common::new_map)
}

/// A permanently empty output-key map (`WHERE` sees no output slots).
fn empty_output_keys() -> &'static TMap<u64, String> {
    static EMPTY: OnceLock<TMap<u64, String>> = OnceLock::new();
    EMPTY.get_or_init(shamir_types::types::common::new_map)
}

/// A permanently empty per-row slot-value map (non-HAVING evaluation).
fn empty_slot_values() -> &'static TMap<u64, QueryValue> {
    static EMPTY: OnceLock<TMap<u64, QueryValue>> = OnceLock::new();
    EMPTY.get_or_init(shamir_types::types::common::new_map)
}

/// A permanently empty ScalarResolver (builtins only), shared across all
/// top-level contexts so `FilterContext::new` never allocates an Arc.
fn builtins_only_resolver() -> ScalarResolver {
    ScalarResolver::builtins_only()
}

impl<'a> FilterContext<'a> {
    /// Reverse overlay (id -> spelling) of the transaction-local interner.
    pub fn interner_overlay_reverse(&self) -> Option<&shamir_collections::TFxMap<u64, String>> {
        self.interner_overlay.as_deref()
    }

    pub(crate) fn resolve_query_value(
        &self,
        value: &shamir_types::types::value::InnerValue,
    ) -> Result<QueryValue, shamir_types::codecs::CodecError> {
        match &self.interner_overlay {
            Some(overlay) => {
                shamir_types::codecs::interned::inner_value_to_query_value_with(value, &|id| {
                    if id >= OVERLAY_ID_BASE {
                        overlay.get(&id).cloned()
                    } else {
                        self.interner
                            .get_str(&InternerKey::new(id))
                            .map(|name| name.to_string())
                    }
                })
            }
            None => {
                shamir_types::codecs::interned::inner_value_to_query_value(value, self.interner)
            }
        }
    }

    pub(crate) fn with_overlay_snapshot(
        mut self,
        reverse: Option<Arc<shamir_collections::TFxMap<u64, String>>>,
    ) -> Self {
        self.interner_overlay = reverse;
        self
    }

    pub(crate) fn with_overlay_ids_snapshot(
        mut self,
        ids: Option<Arc<shamir_collections::TFxMap<String, u64>>>,
    ) -> Self {
        self.interner_overlay_ids = ids;
        self
    }

    pub fn with_read_overlay(
        mut self,
        overlay: &scc::HashMap<String, u64, shamir_collections::THasher>,
    ) -> Self {
        if overlay.is_empty() {
            return self;
        }
        let mut reverse = shamir_collections::new_fx_map_wc(0);
        let mut ids = shamir_collections::new_fx_map();
        overlay.iter_sync(|name, id| {
            reverse.insert(*id, name.clone());
            ids.insert(name.clone(), *id);
            true
        });
        self.interner_overlay_ids = Some(Arc::new(ids));
        self.interner_overlay = Some(Arc::new(reverse));
        self
    }

    pub fn clone_with_read_overlay(
        &self,
        overlay: &scc::HashMap<String, u64, shamir_collections::THasher>,
    ) -> Self {
        let mut cloned = Self::new(self.interner, self.resolved_refs)
            .with_scalars(self.scalars.clone())
            .with_params(self.params);
        cloned.producer_interner = self.producer_interner;
        cloned.producers = self.producers.clone();
        cloned.max_accumulator_bytes = self.max_accumulator_bytes;
        cloned.read_visibility_budget = self.read_visibility_budget;
        cloned.read_visibility_scope = self.read_visibility_scope;
        cloned.row_byte_meter = self.row_byte_meter;
        cloned.row_versions = self.row_versions;
        cloned.cond_cache = self.cond_cache;
        cloned.field_path_cache = self.field_path_cache;
        cloned.query_ref_cache = self.query_ref_cache;
        cloned.with_read_overlay(overlay)
    }

    pub fn resolve_interner_id(&self, name: &str) -> Option<u64> {
        self.interner
            .get_ind(name)
            .map(|key| key.id())
            .or_else(|| self.interner_overlay_ids.as_ref()?.get(name).copied())
    }

    pub fn new(interner: &'a Interner, resolved_refs: &'a TMap<OpSlot, QueryResult>) -> Self {
        Self {
            read_visibility_budget: Some(Duration::from_millis(5000)),
            read_visibility_scope: None,
            row_byte_meter: None,
            row_versions: None,
            max_accumulator_bytes: None,
            interner,
            producer_interner: None,
            producers: None,
            interner_overlay: None,
            interner_overlay_ids: None,
            resolved_refs,
            output_keys: empty_output_keys(),
            scalars: builtins_only_resolver(),
            params: empty_params(),
            slot_values: empty_slot_values(),
            cond_cache: None,
            field_path_cache: None,
            query_ref_cache: None,
            local_cond_cache: new_local_cond_cache(),
        }
    }

    /// Builder: inject the PRODUCER repo's dictionary for `$query` document
    /// resolution (see the `producer_interner` field doc).
    pub fn with_producer_interner(mut self, interner: Option<&'a Interner>) -> Self {
        self.producer_interner = interner;
        self
    }

    /// Builder: inject the per-slot producer dictionaries.
    pub fn with_producers(mut self, producers: Option<Arc<Producers>>) -> Self {
        self.producers = producers;
        self
    }

    /// The dictionaries the field ids of `op`'s result belong to.
    pub fn ref_names(&self, op: &OpSlot) -> Names<'_> {
        match self
            .producers
            .as_ref()
            .and_then(|producers| producers.get(op))
        {
            Some(result) => result.names(),
            None => Names::of(self.producer_interner.unwrap_or(self.interner)),
        }
    }

    /// Builder: inject derived output-slot labels (SELECT/GROUP BY build).
    pub fn with_output_keys(mut self, keys: &'a TMap<u64, String>) -> Self {
        self.output_keys = keys;
        self
    }

    /// Builder: inject per-row output-slot values (HAVING evaluation).
    /// Returns a fresh context; callers rebuild per row from a base context.
    pub fn with_slot_values(mut self, values: &'a TMap<u64, QueryValue>) -> Self {
        self.slot_values = values;
        self
    }

    /// Rebuild this context against one row's output-slot values (HAVING).
    /// Cheap: every field is a borrow or an `Arc` clone. The returned
    /// context borrows the row's slot-value map for the row's lifetime.
    pub fn row_context<'s>(&'s self, values: &'s TMap<u64, QueryValue>) -> FilterContext<'s> {
        let mut cloned = Self::new(self.interner, self.resolved_refs)
            .with_scalars(self.scalars.clone())
            .with_params(self.params)
            .with_output_keys(self.output_keys)
            .with_slot_values(values);
        cloned.producer_interner = self.producer_interner;
        cloned.producers = self.producers.clone();
        cloned.max_accumulator_bytes = self.max_accumulator_bytes;
        cloned.read_visibility_budget = self.read_visibility_budget;
        cloned.read_visibility_scope = self.read_visibility_scope;
        cloned.row_byte_meter = self.row_byte_meter;
        cloned.row_versions = self.row_versions;
        cloned.cond_cache = self.cond_cache;
        cloned.field_path_cache = self.field_path_cache;
        cloned.query_ref_cache = self.query_ref_cache;
        cloned.local_cond_cache = new_local_cond_cache();
        cloned
    }

    /// This context for a read that reports the versions of its rows.
    pub fn with_row_versions<'s>(&'s self, versions: &'s RowVersions<'s>) -> FilterContext<'s> {
        let mut versioned = self.row_context(self.slot_values);
        versioned.interner_overlay = self.interner_overlay.clone();
        versioned.interner_overlay_ids = self.interner_overlay_ids.clone();
        versioned.row_versions = Some(versions);
        versioned
    }

    pub fn with_row_byte_meter(mut self, meter: Option<&'a dyn ReadByteMeter>) -> Self {
        self.row_byte_meter = meter;
        self
    }

    /// Explicit allocated-version read budget for embedded callers.
    pub fn with_read_visibility_budget(mut self, budget: Duration) -> Self {
        self.read_visibility_budget = Some(budget);
        self
    }

    /// Select strict or bounded allocated-version waits for embedded reads.
    pub fn with_read_visibility_wait(mut self, wait: VisibilityWait) -> Self {
        self.read_visibility_budget = match wait {
            VisibilityWait::Strict => None,
            VisibilityWait::Bounded { timeout_ms } => Some(Duration::from_millis(timeout_ms)),
        };
        self
    }

    pub fn with_read_visibility_scope(mut self, scope: &'a dyn ReadVisibilityScope) -> Self {
        self.read_visibility_scope = Some(scope);
        self
    }

    /// Fails once the enclosing execution is cancelled or out of time.
    pub fn check_running(&self) -> Result<(), DbError> {
        match self.read_visibility_scope {
            Some(scope) => scope.check_running(),
            None => Ok(()),
        }
    }

    /// Borrow cancellation for the read visibility wait, if supplied.
    pub fn cancel_handle(&self) -> Option<&CancelHandle> {
        self.read_visibility_scope
            .and_then(|scope| scope.cancel_handle())
    }

    pub fn remaining_read_visibility_budget(&self) -> Option<Duration> {
        match self.read_visibility_scope {
            Some(scope) => Some(scope.read_visibility_budget()),
            None => self.read_visibility_budget,
        }
    }

    pub fn with_max_accumulator_bytes(mut self, max: usize) -> Self {
        self.max_accumulator_bytes = Some(max.min(BatchLimits::CEILING.max_result_size));
        self
    }

    pub fn max_accumulator_bytes(&self) -> usize {
        self.max_accumulator_bytes
            .unwrap_or(BatchLimits::CEILING.max_result_size)
    }

    /// Builder: inject a per-DB scalar resolver with user-registered scalars.
    pub fn with_scalars(mut self, resolver: ScalarResolver) -> Self {
        self.scalars = resolver;
        self
    }

    /// Builder: inject sub-batch params for `$param` resolution (keyed by
    /// `BindingSlot::get()`).
    pub fn with_params(mut self, params: &'a TMap<u64, QueryValue>) -> Self {
        self.params = params;
        self
    }

    /// Builder: inject a pre-compiled `$cond` condition cache (#643).
    /// Only meaningful for callers that pre-scan a static `FilterValue` tree
    /// once (e.g. `SelectProjection::new`) and reuse it across many records —
    /// one-off evaluation contexts (WHERE, `when`, `for_each`, write-value
    /// resolution) should leave this unset.
    pub fn with_cond_cache(mut self, cache: &'a CondCache) -> Self {
        self.cond_cache = Some(cache);
        self
    }

    /// Builder: inject a pre-interned `FieldRef` path cache (F1).
    /// Only meaningful for callers that pre-scan a static `FilterValue` tree
    /// once (e.g. `SelectProjection::new`) and reuse it across many records —
    /// one-off evaluation contexts (WHERE, `when`, `for_each`, write-value
    /// resolution) should leave this unset.
    pub fn with_field_path_cache(mut self, cache: &'a FieldPathCache) -> Self {
        self.field_path_cache = Some(cache);
        self
    }

    /// Builder: inject a lazily-populated `$query`/`QueryRef` resolution
    /// cache (F2). Only meaningful for callers that pre-scan a static
    /// `FilterValue` tree once (e.g. `SelectProjection::new`) and reuse it
    /// across many records — one-off evaluation contexts (WHERE, `when`,
    /// `for_each`, write-value resolution) should leave this unset. The
    /// cache slots are filled lazily on the first row of each scan (not
    /// eagerly at prescan time), because the resolved value depends on
    /// `resolved_refs` runtime data.
    pub fn with_query_ref_cache(mut self, cache: &'a QueryRefCache) -> Self {
        self.query_ref_cache = Some(cache);
        self
    }
}

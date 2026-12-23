//! Field access for validators by lane-1 numeric field ids — zero string
//! spelling on the typed call path.
//!
//! [`RecordFields`] is the universal entry point for both native and WASM
//! validators. Rule paths are [`IdPath`](shamir_query_types::read::IdPath)s of [`FieldId`]s; the validator
//! writes `fields.scalar(&[age_id])` and the backing reaches the stored bytes
//! either through the interned record lens directly ([`ViewFields`]) or by
//! resolving each id through the repo interner at the string-keyed
//! `QueryValue::Map` adapter boundary ([`OwnedFields`]).
//!
//! Two backings ship with Phase 0:
//!
//! - [`ViewFields`] — wraps a zero-copy [`RecordView`] + [`Interner`] reference.
//!   Ids are used as-is (`InternerKey::new(FieldId::get())`); no spelling.
//!   Used for the DELETE path (and will be used for INSERT/UPDATE once the
//!   write path exposes a `RecordView`).
//!
//! - [`OwnedFields`] — wraps a `&QueryValue` (the `QueryValue::Map` form
//!   already produced by INSERT/UPDATE resolved_values). Its keys are
//!   historical strings, so each [`FieldId`] is spelled point-wise through
//!   [`Interner::get_str`] — the only place a spelling is genuinely needed on
//!   this adapter, never stored as a parallel named path.

use std::sync::Arc;

use arc_swap::ArcSwapOption;
use shamir_query_types::read::FieldId;
use shamir_types::codecs::interned::inner_value_to_query_value;
use shamir_types::codecs::CodecError;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::{Kind, RecordRef, RecordView, ScalarRef};
use shamir_types::types::value::{InnerValue, QueryValue};

// ── trait ────────────────────────────────────────────────────────────────────

/// Read-only access to a record's fields by numeric field path.
///
/// Path segments are repository-published [`FieldId`]s — no names, no
/// spelling, no dictionary lookups on this surface.
///
/// `Send + Sync` are required so the `&dyn RecordFields` reference can be
/// held safely across `.await` points on the tokio write path.
pub trait RecordFields: Send + Sync {
    /// Borrowed scalar at `path` (zero-copy for comparable scalars).
    ///
    /// Returns `None` if the path is absent, traverses a non-map, or the leaf
    /// is a container / non-comparable type.
    fn scalar(&self, path: &[FieldId]) -> Option<ScalarRef<'_>>;

    /// Borrowed `&str` at `path` (string scalar only).
    ///
    /// Convenience shorthand for `scalar(path) == Some(ScalarRef::Str(_))`.
    fn str(&self, path: &[FieldId]) -> Option<&str> {
        match self.scalar(path) {
            Some(ScalarRef::Str(s)) => Some(s),
            _ => None,
        }
    }

    /// Classify the value at `path` without extracting it.
    ///
    /// Returns `None` if the path is absent or traverses a non-map.
    fn present(&self, path: &[FieldId]) -> Option<Kind>;

    /// Materialise the value at `path` as an owned [`InnerValue`].
    ///
    /// Intended for containers (List/Map/Set) and other non-scalar types.
    /// Scalar callers should prefer [`scalar`](Self::scalar) (zero-copy).
    fn materialize(&self, path: &[FieldId]) -> Option<InnerValue>;

    /// The value at `path` as records spell it: map keys by name at every
    /// depth, which `materialize` cannot carry on every backing.
    fn named_value(&self, path: &[FieldId]) -> Option<QueryValue>;

    /// Borrow a non-scalar value when it has the same representation as materialization.
    fn borrowed_value(&self, _path: &[FieldId]) -> Option<&QueryValue> {
        None
    }

    /// Materialise the **whole record** as an owned `QueryValue::Map`.
    ///
    /// This is the §5b escape hatch used exclusively by [`WasmRecordValidator`]
    /// to build the `Params` that the WASM guest ABI requires (the guest ABI's
    /// named-map form is a local adapter boundary). Native and declarative
    /// validators never call this method — they use `scalar` / `str` /
    /// `present` by id.
    ///
    /// [`WasmRecordValidator`]: crate::validator::WasmRecordValidator
    fn to_query_value(&self) -> Result<QueryValue, CodecError>;
}

// ── ViewFields ────────────────────────────────────────────────────────────────

/// Single-slot memo of the most recently resolved field path → interner ids.
///
/// A single field is typically probed 2-4 times per record within one
/// `FieldRule::check`/`check_extended` pass (type check, constraint check,
/// one_of/FK/unique materialize — see [`ViewFields::resolve_path`]), each
/// probe re-walking the interner for the SAME path. Content-keyed (the raw
/// path segments, not an address) so a coincidental allocator address reuse
/// across probes can never resolve the wrong field — see
/// `shamir_engine_query::query::filter::caches::field_path_cache` for the concrete hazard an
/// address-keyed cache caused elsewhere in this codebase.
struct PathCache {
    path: Vec<FieldId>,
    ids: Arc<[InternerKey]>,
}

/// [`RecordFields`] backed by a zero-copy [`RecordView`] lens.
///
/// Field ids map to interner keys 1:1 (`InternerKey::new(FieldId::get())`) —
/// no name resolution, no full de-intern of the record. Used on the DELETE
/// path where the record is stored as raw msgpack bytes.
pub struct ViewFields<'a> {
    /// The zero-copy msgpack lens.
    pub view: &'a RecordView<'a>,
    /// The repo interner (base-only — DELETE path, all field names in base).
    pub interner: &'a Interner,
    /// Memoizes the last successfully resolved path (see [`PathCache`]).
    /// `ArcSwapOption` (lock-free) keeps `ViewFields` `Sync` — required
    /// since `&dyn RecordFields` crosses `.await` points on the validator
    /// path. A `ViewFields` is constructed fresh per record (see
    /// `table_manager_validators.rs::run_validators_view`), so this cache
    /// never outlives the record it was built for.
    path_cache: ArcSwapOption<PathCache>,
}

impl<'a> ViewFields<'a> {
    /// Construct a lens over `view`, resolving field names through `interner`.
    pub fn new(view: &'a RecordView<'a>, interner: &'a Interner) -> Self {
        Self {
            view,
            interner,
            path_cache: ArcSwapOption::empty(),
        }
    }

    #[cfg(test)]
    pub(crate) fn cached_path_ids(&self, path: &[FieldId]) -> Option<Arc<[InternerKey]>> {
        self.resolve_path(path).map(|cache| Arc::clone(&cache.ids))
    }

    /// Map an id path to interner keys, memoizing the single most recently
    /// resolved path (see [`PathCache`]) so the repeated probes
    /// `FieldRule::check`/`check_extended` makes for ONE field don't each
    /// rebuild the key slice from scratch.
    fn resolve_path(&self, path: &[FieldId]) -> Option<Arc<PathCache>> {
        if let Some(cached) = self.path_cache.load_full() {
            if cached.path == path {
                return Some(cached);
            }
        }

        let ids: Vec<InternerKey> = path.iter().map(|seg| InternerKey::new(seg.get())).collect();
        let cached = Arc::new(PathCache {
            path: path.to_vec(),
            ids: ids.into(),
        });
        self.path_cache.store(Some(Arc::clone(&cached)));
        Some(cached)
    }
}

impl<'a> RecordFields for ViewFields<'a> {
    fn scalar(&self, path: &[FieldId]) -> Option<ScalarRef<'_>> {
        let ids = self.resolve_path(path)?;
        self.view.scalar_at(&ids.ids)
    }

    fn str(&self, path: &[FieldId]) -> Option<&str> {
        let ids = self.resolve_path(path)?;
        self.view.str_at(&ids.ids)
    }

    fn present(&self, path: &[FieldId]) -> Option<Kind> {
        let ids = self.resolve_path(path)?;
        self.view.present_kind_at(&ids.ids)
    }

    fn materialize(&self, path: &[FieldId]) -> Option<InnerValue> {
        let ids = self.resolve_path(path)?;
        self.view.materialize_at(&ids.ids)
    }

    fn named_value(&self, path: &[FieldId]) -> Option<QueryValue> {
        inner_value_to_query_value(&self.materialize(path)?, self.interner).ok()
    }

    fn to_query_value(&self) -> Result<QueryValue, CodecError> {
        self.view.to_query_value(self.interner)
    }
}

// ── OwnedFields ───────────────────────────────────────────────────────────────

/// [`RecordFields`] backed by a `QueryValue::Map` (string-keyed, owned form).
///
/// Used transitionally on INSERT/UPDATE paths where the record is already a
/// `QueryValue` (the `resolved_values` produced by `write_exec.rs`). Map
/// keys are historical strings, so each [`FieldId`] is spelled point-wise
/// through the repo interner — the local adapter boundary, never a stored
/// parallel named path.
pub struct OwnedFields<'a> {
    /// The underlying `QueryValue` (should be `QueryValue::Map`).
    pub qv: &'a QueryValue,
    /// The repo interner, used only to spell [`FieldId`] → map key.
    pub interner: &'a Interner,
}

impl<'a> OwnedFields<'a> {
    /// Construct a lens over `qv`, spelling ids through `interner`.
    pub fn new(qv: &'a QueryValue, interner: &'a Interner) -> Self {
        Self { qv, interner }
    }
}

/// Navigate a [`QueryValue::Map`] hierarchy by numeric field path, spelling
/// each segment through `interner`.
fn qv_descend<'a>(
    root: &'a QueryValue,
    path: &[FieldId],
    interner: &'a Interner,
) -> Option<&'a QueryValue> {
    if path.is_empty() {
        return None;
    }
    let mut cur = root;
    for seg in path {
        match cur {
            QueryValue::Map(m) => {
                let key = interner.get_str(&InternerKey::new(seg.get()))?;
                cur = m.get(key.as_ref())?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

/// Convert a `QueryValue` scalar leaf to a [`ScalarRef`] (mirrors
/// `inner_to_scalar` from `record_ref.rs`).
fn qv_to_scalar(qv: &QueryValue) -> Option<ScalarRef<'_>> {
    match qv {
        QueryValue::Null => Some(ScalarRef::Null),
        QueryValue::Bool(b) => Some(ScalarRef::Bool(*b)),
        QueryValue::Int(i) => Some(ScalarRef::Int(*i)),
        QueryValue::F64(f) => Some(ScalarRef::F64(*f)),
        QueryValue::Str(s) => Some(ScalarRef::Str(s.as_str())),
        QueryValue::Bin(b) => Some(ScalarRef::Bin(b.as_slice())),
        // Dec, Big, List, Set, Map — not scalars in this context.
        _ => None,
    }
}

/// Classify a `QueryValue` into [`Kind`].
fn qv_to_kind(qv: &QueryValue) -> Kind {
    match qv {
        QueryValue::Null => Kind::Null,
        QueryValue::Bool(_)
        | QueryValue::Int(_)
        | QueryValue::F64(_)
        | QueryValue::Str(_)
        | QueryValue::Bin(_) => Kind::Scalar,
        QueryValue::Dec(_) | QueryValue::Big(_) => Kind::NonComparable,
        QueryValue::List(_) | QueryValue::Set(_) | QueryValue::Map(_) => Kind::Container,
    }
}

/// Convert a `QueryValue` leaf to [`InnerValue`] (shallow, without interner —
/// containers map to `InnerValue::Null` because re-interning map keys needs an
/// interner).
fn qv_to_inner(qv: &QueryValue) -> InnerValue {
    match qv {
        QueryValue::Null => InnerValue::Null,
        QueryValue::Bool(b) => InnerValue::Bool(*b),
        QueryValue::Int(i) => InnerValue::Int(*i),
        QueryValue::F64(f) => InnerValue::F64(*f),
        QueryValue::Str(s) => InnerValue::Str(s.clone()),
        QueryValue::Bin(b) => InnerValue::Bin(b.clone()),
        QueryValue::Dec(d) => InnerValue::Dec(*d),
        QueryValue::Big(b) => InnerValue::Big(b.clone()),
        QueryValue::List(items) => InnerValue::List(items.iter().map(qv_to_inner).collect()),
        QueryValue::Set(items) => {
            // Set items are in a BTreeSet<QueryValue>.
            let mut s = shamir_types::types::common::new_set();
            for v in items {
                s.insert(qv_to_inner(v));
            }
            InnerValue::Set(s)
        }
        // Map keys would need an interner — return Null (rare, containers).
        QueryValue::Map(_) => InnerValue::Null,
    }
}

fn can_borrow_materialized(value: &QueryValue) -> bool {
    match value {
        QueryValue::Map(_) => false,
        QueryValue::List(values) => values.iter().all(can_borrow_materialized),
        QueryValue::Set(values) => values.iter().all(can_borrow_materialized),
        _ => true,
    }
}

impl<'a> RecordFields for OwnedFields<'a> {
    fn scalar(&self, path: &[FieldId]) -> Option<ScalarRef<'_>> {
        qv_descend(self.qv, path, self.interner).and_then(qv_to_scalar)
    }

    fn str(&self, path: &[FieldId]) -> Option<&str> {
        match qv_descend(self.qv, path, self.interner) {
            Some(QueryValue::Str(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    fn present(&self, path: &[FieldId]) -> Option<Kind> {
        qv_descend(self.qv, path, self.interner).map(qv_to_kind)
    }

    fn materialize(&self, path: &[FieldId]) -> Option<InnerValue> {
        qv_descend(self.qv, path, self.interner).map(qv_to_inner)
    }

    fn named_value(&self, path: &[FieldId]) -> Option<QueryValue> {
        qv_descend(self.qv, path, self.interner).cloned()
    }

    fn borrowed_value(&self, path: &[FieldId]) -> Option<&QueryValue> {
        let value = qv_descend(self.qv, path, self.interner)?;
        can_borrow_materialized(value).then_some(value)
    }

    fn to_query_value(&self) -> Result<QueryValue, CodecError> {
        Ok(self.qv.clone())
    }
}

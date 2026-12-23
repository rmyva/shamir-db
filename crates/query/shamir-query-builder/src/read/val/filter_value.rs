//! [`IntoFieldPath`] trait and ergonomic constructors for [`FilterValue`].
//!
//! Wire values are ID-based (FK1): field references carry a resolved
//! [`FieldTarget`], parameters a [`BindingSlot`], and query references a
//! [`RefStep`] of op slot + [`NavStep`]s. Textual spellings are lowered
//! through a [`FieldResolver`](crate::dict::FieldResolver) at construction
//! time; an unknown spelling is a typed refusal — builders never allocate
//! or fetch an ID implicitly.

use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId, NavStep, OpSlot, RefStep};

use crate::dict::{self, DictError, FieldResolver};

// Re-export `FnCall` so callers can pattern-match on the result of
// `func_simple` / `func` without a separate `shamir-query-types` import.
pub use shamir_query_types::filter::FnCall;
// The member selector of `event`.
pub use shamir_query_types::filter::filter_value::ReactiveEventField;

// ── IntoFieldPath trait ──────────────────────────────────────────────

/// Anything that can be converted into a textual field path (a `Vec<String>`
/// of path segments). Purely ergonomic: segments are resolved to
/// [`shamir_query_types::read::FieldId`]s by a [`FieldResolver`] before any
/// wire DTO is constructed. A single string argument is never split on
/// punctuation — only explicit segment forms produce multi-segment paths.
pub trait IntoFieldPath {
    /// Convert into a textual field path.
    fn into_field_path(self) -> Vec<String>;
}

impl IntoFieldPath for &str {
    fn into_field_path(self) -> Vec<String> {
        vec![self.to_owned()]
    }
}

impl IntoFieldPath for String {
    fn into_field_path(self) -> Vec<String> {
        vec![self]
    }
}

impl<const N: usize> IntoFieldPath for [&str; N] {
    fn into_field_path(self) -> Vec<String> {
        self.iter().map(|s| (*s).to_owned()).collect()
    }
}

impl IntoFieldPath for &[&str] {
    fn into_field_path(self) -> Vec<String> {
        self.iter().map(|s| (*s).to_owned()).collect()
    }
}

impl IntoFieldPath for Vec<String> {
    fn into_field_path(self) -> Vec<String> {
        self
    }
}

impl IntoFieldPath for Vec<&str> {
    fn into_field_path(self) -> Vec<String> {
        self.into_iter().map(|s| s.to_owned()).collect()
    }
}

// ── literal passthrough ──────────────────────────────────────────────

/// Wrap any value that already implements `Into<FilterValue>` into a
/// [`FilterValue`].
pub fn lit(v: impl Into<FilterValue>) -> FilterValue {
    v.into()
}

/// Create a filter literal from a `u64`.
///
/// Unified u64 contract (FG-1): values that fit in `i64` (`<= i64::MAX`)
/// become `FilterValue::Int` (unchanged, msgpack-safe). Values above
/// `i64::MAX` are represented as their exact decimal `String` — the SAME
/// representation `Value::Big` / `QueryValue::Big` serialises to on the wire
/// (`serializer.serialize_str(&b.to_string())`). The engine's cross-type
/// comparison layer (`Big`↔`Str` equality) and the lens's `Str(decimal)`
/// mapping for the same bytes mean an `Eq` filter built this way matches a
/// stored `u64 > i64::MAX` field. There is no longer any silent wrapping
/// (the old `v as i64` sign-flipped `u64::MAX` to `-1`).
///
/// This equality guarantee does not imply representation-independent ordering,
/// ranges or membership. String/String ordering is lexical; Big/String
/// ordering is numeric. `Between`, `In`, and `InSet` retain their existing
/// scalar-extraction limits and do not support every storage representation.
///
/// For all other integer widths, use `lit(v)` (which goes through
/// `From<i8/i16/i32/i64/u8/u16/u32>`).
pub fn lit_u64(v: u64) -> FilterValue {
    if v <= i64::MAX as u64 {
        FilterValue::Int(v as i64)
    } else {
        FilterValue::String(v.to_string())
    }
}

// ── binary / null ────────────────────────────────────────────────────

/// Create a [`FilterValue::Binary`] from raw bytes.
pub fn bin(bytes: impl Into<Vec<u8>>) -> FilterValue {
    FilterValue::Binary(bytes.into())
}

/// Create a [`FilterValue::Null`].
pub fn null() -> FilterValue {
    FilterValue::Null
}

// ── field reference ──────────────────────────────────────────────────

/// Create a [`FilterValue::FieldRef`] pointing at a field in the
/// current record.
///
/// Textual segments are resolved through `scope` (FK1: the wire carries a
/// numeric [`shamir_query_types::read::FieldTarget`], never a name).
///
/// ```ignore
/// col(&dict, "email")             // → FieldRef { path: Source([id(email)]) }
/// col(&dict, ["address", "zip"])  // → FieldRef { path: Source([id(address), id(zip)]) }
/// ```
pub fn col(scope: &dyn FieldResolver, path: impl IntoFieldPath) -> Result<FilterValue, DictError> {
    dict::field_target(scope, path).map(|path| FilterValue::FieldRef { path })
}

/// Create a [`FilterValue::LiteralKey`] — a literal document key (row 10
/// reflection). `key` must be a published field ID of the target repo.
pub fn literal_key(key: u64) -> Result<FilterValue, DictError> {
    let key = FieldId::new(key).ok_or(DictError::InvalidFieldId(key))?;
    Ok(FilterValue::LiteralKey { key })
}

/// Create a [`FilterValue::Navigation`] — value navigation steps
/// (`value_nav`/`get_path`/`exists`). An empty step list is the identity
/// navigation. Field steps are resolved through `scope`.
pub fn navigation(
    scope: &dyn FieldResolver,
    steps: impl IntoIterator<Item = NavStepInput>,
) -> Result<FilterValue, DictError> {
    let mut out = Vec::new();
    for step in steps {
        out.push(step.resolve(scope)?);
    }
    Ok(FilterValue::Navigation { steps: out })
}

/// One navigation step in ergonomic form (FK1 row 10).
#[derive(Debug, Clone)]
pub enum NavStepInput {
    /// Map key: a field spelling, resolved through the dictionary scope.
    Key(String),
    /// List index (forward).
    Index(u64),
    /// List index counting from the end.
    IndexFromEnd(i64),
    /// All elements of an array.
    All,
    /// Count/length of an array or map.
    Count,
    /// Projected output column of the producing query.
    Output(u64),
    /// Record identity.
    Identity,
}

impl NavStepInput {
    fn resolve(self, scope: &dyn FieldResolver) -> Result<NavStep, DictError> {
        Ok(match self {
            NavStepInput::Key(name) => NavStep::Field(scope.field(&name)?),
            NavStepInput::Index(i) => NavStep::Index(i),
            NavStepInput::IndexFromEnd(i) => NavStep::IndexFromEnd(i),
            NavStepInput::All => NavStep::All,
            NavStepInput::Count => NavStep::Count,
            NavStepInput::Output(slot) => {
                NavStep::ProjectedColumn(shamir_query_types::read::OutputSlot(slot))
            }
            NavStepInput::Identity => NavStep::Identity,
        })
    }
}

// ── function call ────────────────────────────────────────────────────

/// Create a [`FilterValue::FnCall`] with named arguments.
///
/// Uses [`FnCall::complex`] under the hood.
pub fn func(name: impl Into<String>, args: impl IntoIterator<Item = FilterValue>) -> FilterValue {
    FilterValue::FnCall {
        call: FnCall::complex(name, args.into_iter().collect()),
    }
}

/// Create a no-argument [`FilterValue::FnCall`] — the simple wire form
/// (numeric tag 9). Mirrors the TS builder's `filter.fn(name)` called
/// without args.
pub fn func_simple(name: impl Into<String>) -> FilterValue {
    FilterValue::FnCall {
        call: FnCall::simple(name),
    }
}

// ── parameter reference ──────────────────────────────────────────────

/// Create a [`FilterValue::Param`] referencing a binding slot of the
/// enclosing sub-batch (`SubBatchOp.bind:{B:FilterValue}`).
///
/// Binding slots are request-local and zero-based; the alias a caller used
/// when creating the binding is presentation-only and stays client-side
/// (`Batch` maps label → slot when the binding is declared).
pub fn param(slot: u64) -> FilterValue {
    FilterValue::Param {
        slot: BindingSlot(slot),
    }
}

// ── subscription event ───────────────────────────────────────────────

/// A member of the event behind a `batch` or `call` subscription delivery:
/// the changed table, `"put"`/`"delete"`, the hex record key or the commit
/// version. Refused outside such a delivery.
pub fn event(field: ReactiveEventField) -> FilterValue {
    FilterValue::Reactive { field }
}

// ── query reference ──────────────────────────────────────────────────

/// Create a [`FilterValue::QueryRef`] referencing another op's result by
/// **op slot**, with typed navigation steps.
///
/// Op slots are assigned in declaration order (FK1 row 7); the alias a
/// caller used when declaring the referenced query is presentation-only.
/// `Key` steps are resolved through the dictionary scope.
pub fn qref(
    op: u64,
    scope: &dyn FieldResolver,
    steps: impl IntoIterator<Item = NavStepInput>,
) -> Result<FilterValue, DictError> {
    qref_scoped(op, scope, steps)
}

/// Like [`qref`] but always resolves `Key` steps through the given scope.
pub fn qref_scoped(
    op: u64,
    scope: &dyn FieldResolver,
    steps: impl IntoIterator<Item = NavStepInput>,
) -> Result<FilterValue, DictError> {
    let mut out = Vec::new();
    for step in steps {
        out.push(step.resolve(scope)?);
    }
    Ok(FilterValue::QueryRef {
        reference: RefStep {
            op: OpSlot(op),
            steps: out,
        },
    })
}

/// Create a [`FilterValue::QueryRef`] from pre-resolved [`NavStep`]s (no
/// textual resolution involved).
pub fn qref_steps(op: u64, steps: Vec<NavStep>) -> FilterValue {
    FilterValue::QueryRef {
        reference: RefStep {
            op: OpSlot(op),
            steps,
        },
    }
}

/// Create a [`FilterValue::QueryRef`] referencing the entire result of
/// another op (no steps).
pub fn qref_all(op: u64) -> FilterValue {
    FilterValue::QueryRef {
        reference: RefStep {
            op: OpSlot(op),
            steps: Vec::new(),
        },
    }
}

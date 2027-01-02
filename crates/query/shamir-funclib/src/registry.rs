//! The scalar-function contract every category module builds against.
//!
//! A scalar function is a pure `fn(&[QueryValue]) -> ScalarResult`. The
//! [`ScalarRegistry`] owns a name → [`FnEntry`] table, validates arity on
//! dispatch, and exposes the value-extraction/-construction helpers that all
//! category modules share so argument handling stays uniform.
//!
//! Errors are **machine-readable codes only** — no human text. `ScalarError`
//! uses the stable catalogue [`SCALAR_ERROR_CODES`]; existing output codes are
//! retained, including category-specific codes.

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use shamir_collections::TFxMap;
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

/// Stable code catalogue for built-in scalar outputs. `ScalarError::new` keeps
/// accepting arbitrary custom codes for backward compatibility, so catalogue
/// enforcement is provided by the built-in constructor below.
pub const SCALAR_ERROR_CODES: &[&str] = &[
    "arity",
    "unknown_function",
    "missing_arg",
    "type_mismatch",
    "out_of_range",
    "cast_failed",
    "unknown_type",
    "decode_failed",
    "encode_failed",
    "bad_pattern",
    "bad_regex",
    "bad_bounds",
    "domain",
    "div_by_zero",
    "empty",
    "no_match",
    "bad_pad",
    "missing_key",
    "bad_key",
    "bad_params",
    "bad_unit",
    "compute",
    "parse",
    "scalar_task_failed",
    "not_indexable",
];

/// Machine-readable scalar-error. Carries a stable `code`; the frontend maps the
/// code to a localised human message. No human-facing text lives here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScalarError {
    pub code: String,
}

impl ScalarError {
    /// Construct an error from a custom machine-readable code. This intentionally
    /// remains open for downstream/embedder-defined scalar functions.
    pub fn new(code: impl Into<String>) -> Self {
        Self { code: code.into() }
    }

    pub fn builtin(code: &'static str) -> Self {
        if !SCALAR_ERROR_CODES.contains(&code) {
            panic!("unknown built-in scalar error code");
        }
        Self {
            code: code.to_owned(),
        }
    }
}

impl std::fmt::Display for ScalarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.code)
    }
}

impl std::error::Error for ScalarError {}

/// The result every scalar function returns.
pub type ScalarResult = Result<QueryValue, ScalarError>;

/// A scalar function: pure, `Send + Sync`, dispatched by name.
pub type ScalarFn = Arc<dyn Fn(&[QueryValue]) -> ScalarResult + Send + Sync>;

/// Registry entry: the callable plus its arity bounds and purity metadata.
///
/// `min_args` / `max_args` bound the argument count (`max_args = None` ⇒
/// variadic / unbounded, used by n-ary `min`/`max`). `pure` and `deterministic`
/// describe the function's semantics. `trusted_pure` is an **explicit embedder
/// vouch** (via [`.trusted_pure()`](FnEntry::trusted_pure) or public metadata) that the
/// function is safe to back a functional index — it must be `pure + deterministic`
/// AND the embedder must have audited the native code. A non-vouched function
/// is rejected from the functional-index path.
#[derive(Clone)]
pub struct FnEntry {
    pub f: ScalarFn,
    pub min_args: usize,
    pub max_args: Option<usize>,
    pub pure: bool,
    pub deterministic: bool,
    /// Native embedder vouch for functional-index use, via the builder or
    /// public fields. If `false`, the function
    /// cannot back a functional index even if `pure && deterministic`.
    pub trusted_pure: bool,
}

impl FnEntry {
    /// Convenience constructor for the common case: a pure + deterministic fn
    /// with the given inclusive arity bounds.
    pub fn pure(
        f: impl Fn(&[QueryValue]) -> ScalarResult + Send + Sync + 'static,
        min_args: usize,
        max_args: Option<usize>,
    ) -> Self {
        Self {
            f: Arc::new(f),
            min_args,
            max_args,
            pure: true,
            deterministic: true,
            trusted_pure: false,
        }
    }

    /// Builder: explicitly vouch that this native function is `pure +
    /// deterministic` and safe to back a functional index.
    ///
    /// This is the **index-safety gate**: a lying native scalar (one that
    /// returns different values for the same input, or has side effects)
    /// would silently corrupt a functional index. By requiring an explicit
    /// vouch, the native embedder acknowledges they have audited the function.
    /// Public fields also permit an explicit native vouch; they are trusted metadata.
    ///
    /// Sets `pure = true`, `deterministic = true`, `trusted_pure = true`.
    pub fn trusted_pure(mut self) -> Self {
        self.pure = true;
        self.deterministic = true;
        self.trusted_pure = true;
        self
    }

    /// Whether this entry is eligible to back a functional index.
    pub fn is_indexable(&self) -> bool {
        self.trusted_pure && self.pure && self.deterministic
    }
}

/// Name → [`FnEntry`] table. When functions are registered via
/// [`in_folder`](Self::in_folder), names are folder-qualified (`"math/abs"`,
/// `"value_nav/keys"`); a direct [`register`](Self::register) with no active folder
/// inserts the plain name as-is.
#[derive(Default)]
pub struct ScalarRegistry {
    fns: TFxMap<String, FnEntry>,
    prefix: String,
}

impl ScalarRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self {
            fns: TFxMap::default(),
            prefix: String::new(),
        }
    }

    /// Register a function under `name`. When called inside an
    /// [`in_folder`](Self::in_folder) scope the name is automatically
    /// folder-qualified (`"math/abs"`); otherwise it is stored as-is.
    /// A duplicate qualified name is replaced: the last registration wins.
    pub fn register(&mut self, name: impl Into<String>, entry: FnEntry) {
        let key = if self.prefix.is_empty() {
            name.into()
        } else {
            format!("{}/{}", self.prefix, name.into())
        };
        self.fns.insert(key, entry);
    }

    /// Register everything `f` registers under a `folder/` prefix, so
    /// categories that share a plain name (value_nav/keys vs object/keys,
    /// math/min vs arrays/min) don't collide. Aligns with the
    /// function-folder catalogue (#118).
    pub fn in_folder<F: FnOnce(&mut Self)>(&mut self, folder: &str, f: F) {
        let prev = std::mem::replace(&mut self.prefix, folder.to_string());
        f(self);
        self.prefix = prev;
    }

    /// Look up an entry by name.
    pub fn get(&self, name: &str) -> Option<&FnEntry> {
        self.fns.get(name)
    }

    /// Dispatch `name` with `args`, validating arity first.
    ///
    /// Returns `ScalarError("unknown_function")` if the name is not registered,
    /// or `ScalarError("arity")` if the argument count is outside the entry's
    /// `[min_args, max_args]` bounds.
    pub fn call(&self, name: &str, args: &[QueryValue]) -> ScalarResult {
        let entry = self
            .fns
            .get(name)
            .ok_or_else(|| ScalarError::builtin("unknown_function"))?;
        if args.len() < entry.min_args {
            return Err(ScalarError::builtin("arity"));
        }
        if let Some(max) = entry.max_args {
            if args.len() > max {
                return Err(ScalarError::builtin("arity"));
            }
        }
        (entry.f)(args)
    }

    /// All registered function names (unordered).
    pub fn names(&self) -> Vec<&str> {
        self.fns.keys().map(String::as_str).collect()
    }

    /// Number of registered functions.
    pub fn len(&self) -> usize {
        self.fns.len()
    }

    /// Whether the registry holds no functions.
    pub fn is_empty(&self) -> bool {
        self.fns.is_empty()
    }
}

// ===========================================================================
// Argument extractors — shared by every category module.
//
// All take `(args, i)` and validate both presence ("missing_arg") and type
// ("type_mismatch") / range ("out_of_range"). Numeric extractors coerce across
// the numeric QueryValue variants (Int / Dec / F64 / Bool-as-0/1 where noted)
// so a category fn does not re-implement coercion.
// ===========================================================================

/// Fetch the `i`-th argument or `ScalarError("missing_arg")`.
fn at(args: &[QueryValue], i: usize) -> Result<&QueryValue, ScalarError> {
    args.get(i)
        .ok_or_else(|| ScalarError::builtin("missing_arg"))
}

/// Extract an `i64`. Accepts `Int`, `Bool` (0/1), `Big`, and integral
/// `Dec`/`F64` (rejects fractional or out-of-range values with `"out_of_range"`).
pub fn arg_i64(args: &[QueryValue], i: usize) -> Result<i64, ScalarError> {
    match at(args, i)? {
        QueryValue::Int(n) => Ok(*n),
        QueryValue::Bool(b) => Ok(*b as i64),
        QueryValue::Big(b) => b
            .to_i64()
            .ok_or_else(|| ScalarError::builtin("out_of_range")),
        QueryValue::Dec(d) => {
            if d.fract().is_zero() {
                d.to_i64()
                    .ok_or_else(|| ScalarError::builtin("out_of_range"))
            } else {
                Err(ScalarError::builtin("out_of_range"))
            }
        }
        QueryValue::F64(f) => {
            // Upper bound is EXCLUSIVE: `i64::MAX as f64` rounds up to 2^63,
            // which would saturate in the cast (RV-FUNCLIB-1EF53AB4).
            // `i64::MIN as f64` (-2^63) is exact, so it stays inclusive.
            if f.fract() == 0.0 && f.is_finite() && *f >= i64::MIN as f64 && *f < i64::MAX as f64 {
                Ok(*f as i64)
            } else {
                Err(ScalarError::builtin("out_of_range"))
            }
        }
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

/// Extract a `&str` from a `Str` argument.
pub fn arg_str(args: &[QueryValue], i: usize) -> Result<&str, ScalarError> {
    match at(args, i)? {
        QueryValue::Str(s) => Ok(s.as_str()),
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

/// Extract an `f64`. Accepts `F64`, `Int`, `Dec` (lossy), `Big` (lossy), and
/// `Bool` (0/1).
pub fn arg_f64(args: &[QueryValue], i: usize) -> Result<f64, ScalarError> {
    match at(args, i)? {
        QueryValue::F64(f) => Ok(*f),
        QueryValue::Int(n) => Ok(*n as f64),
        QueryValue::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        QueryValue::Dec(d) => d
            .to_f64()
            .ok_or_else(|| ScalarError::builtin("out_of_range")),
        QueryValue::Big(b) => b
            .to_f64()
            .ok_or_else(|| ScalarError::builtin("out_of_range")),
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

/// Extract a [`Decimal`]. Accepts `Dec`, `Int`, `Big`, `Bool` (0/1), and finite
/// `F64`.
pub fn arg_dec(args: &[QueryValue], i: usize) -> Result<Decimal, ScalarError> {
    match at(args, i)? {
        QueryValue::Dec(d) => Ok(*d),
        QueryValue::Int(n) => Ok(Decimal::from(*n)),
        QueryValue::Bool(b) => Ok(Decimal::from(*b as i64)),
        QueryValue::F64(f) => {
            Decimal::from_f64_retain(*f).ok_or_else(|| ScalarError::builtin("out_of_range"))
        }
        QueryValue::Big(b) => b
            .to_i128()
            .and_then(|n| Decimal::try_from_i128_with_scale(n, 0).ok())
            .ok_or_else(|| ScalarError::builtin("out_of_range")),
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

/// Extract a `bool` from a `Bool` argument.
pub fn arg_bool(args: &[QueryValue], i: usize) -> Result<bool, ScalarError> {
    match at(args, i)? {
        QueryValue::Bool(b) => Ok(*b),
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

/// Extract a `&[QueryValue]` from a `List` argument.
pub fn arg_list(args: &[QueryValue], i: usize) -> Result<&[QueryValue], ScalarError> {
    match at(args, i)? {
        QueryValue::List(l) => Ok(l.as_slice()),
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

/// Extract a `&[u8]` from a `Bin` argument.
pub fn arg_bytes(args: &[QueryValue], i: usize) -> Result<&[u8], ScalarError> {
    match at(args, i)? {
        QueryValue::Bin(b) => Ok(b.as_slice()),
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

// ===========================================================================
// Value constructors — shared by every category module.
// ===========================================================================

/// Construct an `Int`.
pub fn v_int(n: i64) -> QueryValue {
    QueryValue::Int(n)
}

/// Ceiling on a text a function builds out of its arguments. A short pattern can
/// ask for terabytes, so the size is checked before the text is built. No request
/// frame carries a longer one.
pub(crate) const MAX_BUILT_TEXT_BYTES: usize = 16 << 20;

/// Refuse a text of `bytes` (`None`: more than a number can hold).
pub(crate) fn check_built_text(bytes: Option<usize>) -> Result<(), ScalarError> {
    match bytes {
        Some(bytes) if bytes <= MAX_BUILT_TEXT_BYTES => Ok(()),
        _ => Err(ScalarError::builtin("out_of_range")),
    }
}

/// Construct a `Str`.
pub fn v_str(s: String) -> QueryValue {
    QueryValue::Str(s)
}

/// Construct a `Bool`.
pub fn v_bool(b: bool) -> QueryValue {
    QueryValue::Bool(b)
}

/// True for a nonzero `f64` too small for the 28 decimal places of a `Dec` to
/// keep its digits (the smallest ones would read as zero).
pub(crate) fn stays_f64(f: f64) -> bool {
    f != 0.0 && f.abs() < 1e-11
}

/// Construct a numeric value from an `f64`, stored as `Dec` to keep the value
/// model decimal-first (per the design doc: "decimal math uses `Dec`"), except
/// that a nonzero value below `1e-11` in magnitude stays `F64`. A non-finite
/// `f64` (NaN/±∞) yields `ScalarError("out_of_range")`.
pub fn v_f64(f: f64) -> ScalarResult {
    if stays_f64(f) {
        return Ok(QueryValue::F64(f));
    }
    Decimal::from_f64_retain(f)
        .map(QueryValue::Dec)
        .ok_or_else(|| ScalarError::builtin("out_of_range"))
}

/// Construct a `Dec`.
pub fn v_dec(d: Decimal) -> QueryValue {
    QueryValue::Dec(d)
}

/// Construct a `List`.
pub fn v_list(items: Vec<QueryValue>) -> QueryValue {
    QueryValue::List(items)
}

/// Construct a `Bin`.
pub fn v_bytes(b: Vec<u8>) -> QueryValue {
    QueryValue::Bin(b)
}

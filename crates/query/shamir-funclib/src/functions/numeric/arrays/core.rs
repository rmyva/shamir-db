//! `/arrays` scalar category — list operations over a single record's `List`
//! value.
//!
//! Functions registered locally by `register` (plain names); `register_builtins`
//! dispatches them under the production `arrays/` folder prefix:
//! `length get slice contains index_of first last flatten distinct sort
//!  sort_desc join sum min max avg`.
//!
//! Conventions (mirroring [`crate::math`]):
//! - The array argument is always a `List`, extracted via [`arg_list`]; a
//!   non-list yields `ScalarError("type_mismatch")`.
//! - Index / length arguments go through [`arg_i64`]; a negative value yields
//!   `ScalarError("out_of_range")`.
//! - `min` and `max` use [`crate::compare::compare`] (cross-type total order),
//!   returning the winning element as-is; an empty array yields
//!   `ScalarError("empty")`.
//! - The numeric reductions (`sum`, `avg`) coerce each element to [`Decimal`]
//!   via [`arg_dec`] and return a `Dec`, preserving precision; a non-numeric
//!   element yields `type_mismatch` and an empty array yields
//!   `ScalarError("empty")`.
//! - `sort` / `sort_desc` order elements by [`crate::compare::compare`] (the
//!   cross-type total order — same as `min`/`max`). This handles string
//!   arrays, mixed-type arrays, and numeric arrays uniformly; `compare`'s
//!   own same-subtype numeric fast paths (`Int vs Int`, `Dec vs Dec`, etc.)
//!   keep the homogeneous-numeric case fast with no separate branch.
//! - Accessors over an empty array (`first`, `last`) yield
//!   `ScalarError("empty")`; out-of-bounds `get` yields `out_of_range`.
//!
//! Every function here is pure + deterministic but remains unvouched for indexing.

use crate::compare::compare;
use crate::registry::{
    arg_dec, arg_i64, arg_list, arg_str, check_built_text, v_bool, v_dec, v_int, v_list, v_str,
    FnEntry, ScalarError, ScalarRegistry,
};
use rust_decimal::Decimal;
use shamir_collections::new_fx_set_wc;
use shamir_types::types::value::QueryValue;
use std::cmp::Ordering;

/// Register the `/arrays` functions.
pub fn register(reg: &mut ScalarRegistry) {
    reg.register(
        "length",
        FnEntry::pure(|a| Ok(v_int(arg_list(a, 0)?.len() as i64)), 1, Some(1)),
    );
    reg.register(
        "get",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                let i = arg_i64(a, 1)?;
                if i < 0 || i as usize >= arr.len() {
                    return Err(ScalarError::builtin("out_of_range"));
                }
                Ok(arr[i as usize].clone())
            },
            2,
            Some(2),
        ),
    );
    reg.register(
        "slice",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                let start = arg_i64(a, 1)?;
                let len = arg_i64(a, 2)?;
                if start < 0 || len < 0 {
                    return Err(ScalarError::builtin("out_of_range"));
                }
                let start = (start as usize).min(arr.len());
                let end = start.saturating_add(len as usize).min(arr.len());
                Ok(v_list(arr[start..end].to_vec()))
            },
            3,
            Some(3),
        ),
    );
    reg.register(
        "contains",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                let needle = a
                    .get(1)
                    .ok_or_else(|| ScalarError::builtin("missing_arg"))?;
                Ok(v_bool(arr.iter().any(|e| e == needle)))
            },
            2,
            Some(2),
        ),
    );
    reg.register(
        "index_of",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                let needle = a
                    .get(1)
                    .ok_or_else(|| ScalarError::builtin("missing_arg"))?;
                let idx = arr
                    .iter()
                    .position(|e| e == needle)
                    .map(|p| p as i64)
                    .unwrap_or(-1);
                Ok(v_int(idx))
            },
            2,
            Some(2),
        ),
    );
    reg.register(
        "first",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                arr.first()
                    .cloned()
                    .ok_or_else(|| ScalarError::builtin("empty"))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "last",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                arr.last()
                    .cloned()
                    .ok_or_else(|| ScalarError::builtin("empty"))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "flatten",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                let mut out: Vec<QueryValue> = Vec::new();
                for e in arr {
                    match e {
                        QueryValue::List(inner) => out.extend(inner.iter().cloned()),
                        _ => return Err(ScalarError::builtin("type_mismatch")),
                    }
                }
                Ok(v_list(out))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "distinct",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                // O(N) order-preserving dedup. Membership test is O(1) amortised
                // via an `FxHasher`-keyed set (`TFxSet`) instead of the legacy
                // O(N) linear scan of the kept-so-far vector (which made the
                // whole call O(N²) full `PartialEq` comparisons on
                // `QueryValue`). The output order (first occurrence) is
                // preserved by only pushing into `out` on the same first-sight
                // that succeeded in `seen`.
                //
                // Semantics: uses `QueryValue`'s existing `Hash`/`Eq` impls
                // (`Value<Key>` hand-hashes floats, canonicalizing NaN
                // payloads and -0.0 to +0.0 so equal floats hash equally).
                // That matches the legacy `==` behaviour for every variant.
                let mut out: Vec<QueryValue> = Vec::with_capacity(arr.len());
                let mut seen = new_fx_set_wc(arr.len());
                for e in arr {
                    if seen.insert(e.clone()) {
                        out.push(e.clone());
                    }
                }
                Ok(v_list(out))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "sort",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                let mut out = arr.to_vec();
                out.sort_by(compare);
                Ok(v_list(out))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "sort_desc",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                let mut out = arr.to_vec();
                out.sort_by(|x, y| compare(x, y).reverse());
                Ok(v_list(out))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "join",
        FnEntry::pure(
            |a| {
                let arr = arg_list(a, 0)?;
                let sep = arg_str(a, 1)?;
                let mut parts: Vec<&str> = Vec::with_capacity(arr.len());
                for e in arr {
                    match e {
                        QueryValue::Str(s) => parts.push(s.as_str()),
                        _ => return Err(ScalarError::builtin("type_mismatch")),
                    }
                }
                let bytes = parts
                    .iter()
                    .try_fold(0usize, |sum, part| sum.checked_add(part.len()))
                    .zip(sep.len().checked_mul(parts.len().saturating_sub(1)))
                    .and_then(|(text, separators)| text.checked_add(separators));
                check_built_text(bytes)?;
                Ok(v_str(parts.join(sep)))
            },
            2,
            Some(2),
        ),
    );
    reg.register("sum", FnEntry::pure(|a| reduce(a, Reduce::Sum), 1, Some(1)));
    reg.register("min", FnEntry::pure(|a| reduce(a, Reduce::Min), 1, Some(1)));
    reg.register("max", FnEntry::pure(|a| reduce(a, Reduce::Max), 1, Some(1)));
    reg.register("avg", FnEntry::pure(|a| reduce(a, Reduce::Avg), 1, Some(1)));
}

enum Reduce {
    Sum,
    Min,
    Max,
    Avg,
}

/// Reduction over the elements of the single `List` argument.
///
/// `Min`/`Max` use [`compare`] (cross-type total order), returning the element
/// as-is. `Sum`/`Avg` coerce each element via [`arg_dec`] and stay numeric.
/// An empty array yields `"empty"`.
fn reduce(args: &[QueryValue], kind: Reduce) -> crate::registry::ScalarResult {
    let arr = arg_list(args, 0)?;
    if arr.is_empty() {
        return Err(ScalarError::builtin("empty"));
    }
    match kind {
        Reduce::Min | Reduce::Max => {
            let mut acc = arr[0].clone();
            for v in &arr[1..] {
                let ord = compare(&acc, v);
                acc = match kind {
                    Reduce::Min => {
                        if ord == Ordering::Greater {
                            v.clone()
                        } else {
                            acc
                        }
                    }
                    Reduce::Max => {
                        if ord == Ordering::Less {
                            v.clone()
                        } else {
                            acc
                        }
                    }
                    _ => unreachable!(),
                };
            }
            Ok(acc)
        }
        Reduce::Sum | Reduce::Avg => {
            // Checked accumulation: Decimal overflow -> "out_of_range",
            // never a panic (RV-FUNCLIB-0CEB1AB2).
            let mut acc: Decimal = arg_dec(arr, 0)?;
            for i in 1..arr.len() {
                acc = acc
                    .checked_add(arg_dec(arr, i)?)
                    .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
            }
            if let Reduce::Avg = kind {
                acc = acc
                    .checked_div(Decimal::from(arr.len()))
                    .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
            }
            Ok(v_dec(acc))
        }
    }
}

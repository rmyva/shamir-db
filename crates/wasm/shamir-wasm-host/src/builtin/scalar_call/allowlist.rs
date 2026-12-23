use shamir_types::types::value::QueryValue;

/// Ceiling on a string result, the funclib string amplification bound.
pub(crate) const MAX_RESULT_BYTES: u64 = 1 << 20;
/// Ceiling on a list result and on the arguments of a variadic call, the
/// guest decoder's container entry cap.
pub(crate) const MAX_ITEMS: u64 = 100_000;

/// Argument and result kinds the host accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScalarKind {
    Str,
    Int,
    Bool,
    /// A list of strings; only ever a result.
    StrList,
    /// A finite float64.
    Float,
    /// An integer or a finite float64, one of the two for the whole call.
    Num,
}

/// One registry function a guest may call.
pub(crate) struct AllowedScalar {
    pub(crate) name: &'static str,
    pub(crate) params: &'static [ScalarKind],
    pub(crate) result: ScalarKind,
    /// The last parameter may repeat, so the arity is a minimum.
    pub(crate) variadic: bool,
    /// Upper bound of the result bytes for checked arguments, charged as fuel
    /// before the call; `None` when the result cannot fit under the ceiling.
    pub(crate) output_bound: fn(&[QueryValue]) -> Option<u64>,
}

const fn fixed(
    name: &'static str,
    params: &'static [ScalarKind],
    result: ScalarKind,
    output_bound: fn(&[QueryValue]) -> Option<u64>,
) -> AllowedScalar {
    AllowedScalar {
        name,
        params,
        result,
        variadic: false,
        output_bound,
    }
}

const ONE: &[ScalarKind] = &[ScalarKind::Str];
const TWO: &[ScalarKind] = &[ScalarKind::Str, ScalarKind::Str];
const THREE: &[ScalarKind] = &[ScalarKind::Str, ScalarKind::Str, ScalarKind::Str];
const PAD: &[ScalarKind] = &[ScalarKind::Str, ScalarKind::Int, ScalarKind::Str];
const ONE_INT: &[ScalarKind] = &[ScalarKind::Int];
const TWO_INT: &[ScalarKind] = &[ScalarKind::Int, ScalarKind::Int];
const ONE_FLOAT: &[ScalarKind] = &[ScalarKind::Float];
const ONE_NUM: &[ScalarKind] = &[ScalarKind::Num];
const THREE_NUM: &[ScalarKind] = &[ScalarKind::Num, ScalarKind::Num, ScalarKind::Num];

/// The whole reachable surface of the registry.
pub(crate) const ALLOWED_SCALARS: &[AllowedScalar] = &[
    fixed("math/abs", ONE_INT, ScalarKind::Int, |_| Some(9)),
    fixed("math/between", THREE_NUM, ScalarKind::Bool, |_| Some(1)),
    fixed("math/ceil", ONE_FLOAT, ScalarKind::Int, |_| Some(9)),
    fixed("math/clamp", THREE_NUM, ScalarKind::Num, |_| Some(9)),
    fixed("math/floor", ONE_FLOAT, ScalarKind::Int, |_| Some(9)),
    AllowedScalar {
        name: "math/max",
        params: ONE_NUM,
        result: ScalarKind::Num,
        variadic: true,
        output_bound: |_| Some(9),
    },
    AllowedScalar {
        name: "math/min",
        params: ONE_NUM,
        result: ScalarKind::Num,
        variadic: true,
        output_bound: |_| Some(9),
    },
    fixed("math/mod", TWO_INT, ScalarKind::Int, |_| Some(9)),
    fixed("math/neg", ONE_INT, ScalarKind::Int, |_| Some(9)),
    fixed("math/round", ONE_FLOAT, ScalarKind::Int, |_| Some(9)),
    fixed("math/sign", ONE_INT, ScalarKind::Int, |_| Some(9)),
    fixed("math/sqrt", ONE_FLOAT, ScalarKind::Float, |_| Some(9)),
    fixed("math/trunc", ONE_FLOAT, ScalarKind::Int, |_| Some(9)),
    fixed("strings/byte_length", ONE, ScalarKind::Int, |_| Some(9)),
    AllowedScalar {
        name: "strings/concat",
        params: ONE,
        result: ScalarKind::Str,
        variadic: true,
        output_bound: concat_bound,
    },
    fixed("strings/contains", TWO, ScalarKind::Bool, |_| Some(1)),
    fixed("strings/ends_with", TWO, ScalarKind::Bool, |_| Some(1)),
    fixed("strings/index_of", TWO, ScalarKind::Int, |_| Some(9)),
    fixed("strings/length", ONE, ScalarKind::Int, |_| Some(9)),
    // lowercasing grows a character by at most half
    fixed("strings/lower", ONE, ScalarKind::Str, |args| {
        Some(first_len(args).saturating_mul(2))
    }),
    fixed("strings/ltrim", ONE, ScalarKind::Str, |args| {
        Some(first_len(args))
    }),
    fixed("strings/pad_left", PAD, ScalarKind::Str, pad_bound),
    fixed("strings/pad_right", PAD, ScalarKind::Str, pad_bound),
    fixed(
        "strings/repeat",
        &[ScalarKind::Str, ScalarKind::Int],
        ScalarKind::Str,
        repeat_bound,
    ),
    fixed("strings/replace", THREE, ScalarKind::Str, replace_bound),
    fixed("strings/reverse", ONE, ScalarKind::Str, |args| {
        Some(first_len(args))
    }),
    fixed("strings/rtrim", ONE, ScalarKind::Str, |args| {
        Some(first_len(args))
    }),
    fixed("strings/split", TWO, ScalarKind::StrList, split_bound),
    fixed("strings/starts_with", TWO, ScalarKind::Bool, |_| Some(1)),
    fixed(
        "strings/substring",
        &[ScalarKind::Str, ScalarKind::Int, ScalarKind::Int],
        ScalarKind::Str,
        |args| Some(first_len(args)),
    ),
    fixed("strings/trim", ONE, ScalarKind::Str, |args| {
        Some(first_len(args))
    }),
    // uppercasing turns a two-byte character into at most three of them
    fixed("strings/upper", ONE, ScalarKind::Str, |args| {
        Some(first_len(args).saturating_mul(3))
    }),
    fixed("validate/is_email", ONE, ScalarKind::Bool, |_| Some(1)),
    fixed("validate/is_ipv4", ONE, ScalarKind::Bool, |_| Some(1)),
    fixed("validate/is_phone", ONE, ScalarKind::Bool, |_| Some(1)),
    fixed("validate/is_url", ONE, ScalarKind::Bool, |_| Some(1)),
    fixed("validate/is_uuid", ONE, ScalarKind::Bool, |_| Some(1)),
];

/// The allowlisted function with exactly these name bytes.
pub(crate) fn allowed(name: &[u8]) -> Option<&'static AllowedScalar> {
    ALLOWED_SCALARS
        .iter()
        .find(|entry| entry.name.as_bytes() == name)
}

fn text_at(args: &[QueryValue], position: usize) -> &str {
    match args.get(position) {
        Some(QueryValue::Str(text)) => text,
        _ => "",
    }
}

fn int_at(args: &[QueryValue], position: usize) -> i64 {
    match args.get(position) {
        Some(QueryValue::Int(value)) => *value,
        _ => 0,
    }
}

fn first_len(args: &[QueryValue]) -> u64 {
    text_at(args, 0).len() as u64
}

fn within_ceiling(total: &u64) -> bool {
    *total <= MAX_RESULT_BYTES
}

/// Exact result length.
fn concat_bound(args: &[QueryValue]) -> Option<u64> {
    (0..args.len())
        .try_fold(0u64, |total, position| {
            total.checked_add(text_at(args, position).len() as u64)
        })
        .filter(within_ceiling)
}

/// Exact result length; a negative count is left to the function to refuse.
fn repeat_bound(args: &[QueryValue]) -> Option<u64> {
    let count = u64::try_from(int_at(args, 1)).unwrap_or(0);
    first_len(args).checked_mul(count).filter(within_ceiling)
}

/// Exact result length, from the matches the function will replace.
fn replace_bound(args: &[QueryValue]) -> Option<u64> {
    let (text, from, to) = (text_at(args, 0), text_at(args, 1), text_at(args, 2));
    let matches = text.matches(from).count() as u64;
    let kept = (text.len() as u64).saturating_sub(matches.saturating_mul(from.len() as u64));
    matches
        .checked_mul(to.len() as u64)
        .and_then(|added| added.checked_add(kept))
        .filter(within_ceiling)
}

/// Exact result length; a negative width and a pad that is not one character
/// are left to the function to refuse.
fn pad_bound(args: &[QueryValue]) -> Option<u64> {
    let text = text_at(args, 0);
    let mut pad = text_at(args, 2).chars();
    let (Some(pad), None) = (pad.next(), pad.next()) else {
        return Some(0);
    };
    let Ok(width) = u64::try_from(int_at(args, 1)) else {
        return Some(0);
    };
    let current = text.chars().count() as u64;
    if current >= width {
        return Some(text.len() as u64);
    }
    (width - current)
        .checked_mul(pad.len_utf8() as u64)
        .and_then(|added| added.checked_add(text.len() as u64))
        .filter(within_ceiling)
}

/// The pieces with their headers; an empty separator is left to the function
/// to refuse. More pieces than a list may hold are refused.
fn split_bound(args: &[QueryValue]) -> Option<u64> {
    let (text, separator) = (text_at(args, 0), text_at(args, 1));
    if separator.is_empty() {
        return Some(0);
    }
    let pieces = text.matches(separator).count() as u64 + 1;
    (pieces <= MAX_ITEMS).then(|| text.len() as u64 + 5 * pieces + 5)
}

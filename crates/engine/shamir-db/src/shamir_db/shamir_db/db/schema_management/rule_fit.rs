//! Whether a rule can be enforced as written: which constraints judge a field
//! of which type, and which defaults a write stamps. A rule that fails here is
//! refused when it is set; a stored one is only reported.

use crate::query::admin::{ConstraintsDto, FieldRuleDto};
use crate::query::filter::{FilterValue, FnCall};

/// The type tags of a rule; another tag is the parser's to refuse.
const TYPES: [&str; 11] = [
    "string", "int", "f64", "dec", "bool", "bin", "list", "map", "set", "null", "any",
];

/// Whether `constraint` can judge a field typed `ty`.
pub(super) fn constraint_fits(constraint: &str, ty: &str) -> bool {
    if !TYPES.contains(&ty) {
        return true;
    }
    match constraint {
        "min" | "max" => matches!(ty, "int" | "f64" | "dec" | "any"),
        "len" | "min_len" | "max_len" => matches!(ty, "string" | "list" | "map" | "set" | "any"),
        // The server stamps an integer.
        "unsigned" | "auto_now" | "auto_now_add" => matches!(ty, "int" | "any"),
        "array_of" => ty == "list",
        "format" => matches!(ty, "string" | "any"),
        "compare" => matches!(ty, "string" | "int" | "f64" | "dec" | "bool" | "any"),
        // A `null` field holds no value to judge.
        "one_of" | "scalar" | "unique" | "foreign_key" => ty != "null",
        _ => true,
    }
}

/// Why no value of type `ty` can be stored, or `None`.
pub(super) fn unheld_type(ty: &str) -> Option<&'static str> {
    match ty {
        "dec" => Some("type dec: a record holds no decimal; use string, int or f64"),
        "set" => Some("type set: a record holds no set; use list"),
        _ => None,
    }
}

/// Why a write would never stamp `default`, or `None`.
pub(super) fn default_fault(default: &FilterValue) -> Option<String> {
    match default {
        FilterValue::Param { .. } => Some("default: a parameter lives in one request".into()),
        FilterValue::Expr { .. } => Some("default: $expr is not evaluated on a write".into()),
        FilterValue::FnCall { call } => call_fault(call),
        FilterValue::Array(items) => items.iter().find_map(default_fault),
        _ => None,
    }
}

/// A default is computed by the built-in scalars, over scalar arguments.
fn call_fault(call: &FnCall) -> Option<String> {
    let (name, args) = (call.name(), call.args());
    let Some(entry) = shamir_funclib::static_builtin().get(name) else {
        return Some(format!("default: '{name}' is not a built-in function"));
    };
    if args.len() < entry.min_args || entry.max_args.is_some_and(|max| args.len() > max) {
        return Some(format!(
            "default: '{name}' does not take {} arguments",
            args.len()
        ));
    }
    args.iter().find_map(|arg| match arg {
        FilterValue::Array(_) => Some("default: a list argument is not evaluated".into()),
        other => default_fault(other),
    })
}

/// Why `rule` cannot be enforced as written, or `None`.
pub(crate) fn rule_fault(rule: &FieldRuleDto) -> Option<String> {
    let ConstraintsDto {
        required: _,
        nullable: _,
        unsigned,
        min,
        max,
        len,
        max_len,
        min_len,
        one_of,
        default,
        array_of,
        scalar,
        format,
        compare,
        foreign_key,
        unique,
        auto_now,
        auto_now_add,
    } = &rule.constraints;
    if one_of.as_ref().is_some_and(Vec::is_empty) {
        return Some("one_of is empty and lists no value; omit it to allow any".into());
    }
    let set = [
        ("unsigned", *unsigned == Some(true)),
        ("min", min.is_some()),
        ("max", max.is_some()),
        ("len", len.is_some()),
        ("max_len", max_len.is_some()),
        ("min_len", min_len.is_some()),
        ("one_of", one_of.is_some()),
        ("array_of", array_of.is_some()),
        ("scalar", scalar.is_some()),
        ("format", format.is_some()),
        ("compare", compare.is_some()),
        ("foreign_key", foreign_key.is_some()),
        ("unique", *unique == Some(true)),
        ("auto_now", *auto_now),
        ("auto_now_add", *auto_now_add),
    ];
    let misfit = set
        .iter()
        .find(|(name, set)| *set && !constraint_fits(name, &rule.r#type));
    if let Some((name, _)) = misfit {
        return Some(format!(
            "{name} does not apply to a field of type {}",
            rule.r#type
        ));
    }
    let types = [Some(rule.r#type.as_str()), array_of.as_deref()];
    if let Some(fault) = types.into_iter().flatten().find_map(unheld_type) {
        return Some(fault.into());
    }
    default.as_ref().and_then(default_fault)
}

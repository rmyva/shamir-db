//! What earlier versions may have stored in a schema, reported at start.

use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::value::QueryValue;

use super::rule_fit::{constraint_fits, default_fault, unheld_type};
use crate::query::filter::{query_value_to_filter_value, FilterValue};

fn holds_null(member: &QueryValue) -> bool {
    match member {
        QueryValue::Null => true,
        QueryValue::List(items) => items.iter().any(holds_null),
        QueryValue::Map(members) => members.values().any(holds_null),
        _ => false,
    }
}

/// Whether a stored value holds a parameter marker at any depth.
pub(super) fn holds_param(value: &QueryValue) -> bool {
    match value {
        QueryValue::List(items) => items.iter().any(holds_param),
        QueryValue::Map(members) => members
            .iter()
            .any(|(key, value)| key == "$param" || key == "Param" || holds_param(value)),
        _ => false,
    }
}

/// The path of a stored rule, spelled and joined by dots.
fn dotted(rule: &QueryValue, interner: &Interner) -> String {
    let spelled = |id: &QueryValue| {
        id.as_i64()
            .and_then(|id| interner.get_str(&InternerKey::new(id as u64)))
    };
    let segments = rule.get("path").and_then(QueryValue::as_array);
    segments
        .into_iter()
        .flatten()
        .map(|id| spelled(id).map_or_else(|| format!("{id:?}"), |name| name.to_string()))
        .collect::<Vec<_>>()
        .join(".")
}

/// The dotted paths of the stored rules whose `one_of` holds a null. Servers
/// before the refusal of lossy literals stored a map member as null.
pub(crate) fn null_member_paths(schema: &QueryValue, interner: &Interner) -> Vec<String> {
    let Some(rules) = schema.as_array() else {
        return Vec::new();
    };
    rules
        .iter()
        .filter(|rule| {
            rule.get("one_of")
                .and_then(QueryValue::as_array)
                .is_some_and(|members| members.iter().any(holds_null))
        })
        .map(|rule| dotted(rule, interner))
        .collect()
}

fn stored_default_fault(default: &QueryValue) -> Option<String> {
    // A parameter has no typed reading from the catalogue.
    if holds_param(default) {
        return Some("default: a parameter lives in one request".into());
    }
    query_value_to_filter_value(default)
        .or_else(|| FilterValue::try_from_query_value_ref(default).ok())
        .as_ref()
        .and_then(default_fault)
}

/// Why the stored rule would be refused if it were set now.
fn stored_fault(rule: &QueryValue) -> Option<String> {
    let ty = rule.get("type").and_then(QueryValue::as_str)?;
    let elements = rule.get("array_of").and_then(QueryValue::as_str);
    let types = [Some(ty), elements];
    if let Some(fault) = types.into_iter().flatten().find_map(unheld_type) {
        return Some(fault.into());
    }
    rule.as_object()?.iter().find_map(|(key, value)| {
        let key = key.as_str();
        if key == "default" {
            return stored_default_fault(value);
        }
        if matches!(value, QueryValue::Bool(false)) {
            return None;
        }
        if !matches!(key, "required" | "nullable") && !constraint_fits(key, ty) {
            return Some(format!("{key} does not apply to a field of type {ty}"));
        }
        match (key, value) {
            ("one_of", QueryValue::List(members)) if members.is_empty() => {
                Some("one_of is empty and allows any value".into())
            }
            ("min" | "max", QueryValue::F64(bound)) if bound.is_nan() => {
                Some(format!("{key}: NaN bounds nothing"))
            }
            _ => None,
        }
    })
}

/// The stored rules that would be refused if they were set now: `(dotted path,
/// why)`. They keep working as before.
pub(crate) fn refused_rules(schema: &QueryValue, interner: &Interner) -> Vec<(String, String)> {
    let Some(rules) = schema.as_array() else {
        return Vec::new();
    };
    rules
        .iter()
        .filter_map(|rule| Some((dotted(rule, interner), stored_fault(rule)?)))
        .collect()
}

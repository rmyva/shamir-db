//! Values the dictionary only names: serde default functions, the `#[default]`
//! variants of enums, and the values a skip predicate leaves out.

use super::{Fallback, Ty};
use crate::request::{Key, Wire};

/// The `#[default]` variant of the enums that stand in a member with a bare
/// `default`; a test compares them with the Rust types.
pub(super) const ENUM_DEFAULTS: &[(&str, u64)] = &[
    ("DeliverMode", 0),
    ("EventMask", 0),
    ("FkAction", 0),
    ("OrderDirection", 0),
    ("Pagination", 3),
    ("ReplDirection", 0),
    ("ReplMode", 0),
    ("Temporal", 0),
    ("UpdateReturnMode", 1),
];

/// The value of a bare `default` of a type.
pub(super) fn of_type(ty: &Ty) -> Option<Fallback> {
    let value = match ty {
        Ty::Bool => Wire::Bool(false),
        Ty::Unsigned(_) => Wire::U64(0),
        Ty::Str => Wire::Str(""),
        Ty::Option(_) => Wire::Nil,
        Ty::List(_) => Wire::Array(Vec::new()),
        Ty::Named("TMap") => Wire::Map(Vec::new()),
        Ty::Named(name) => {
            let (_, id) = ENUM_DEFAULTS.iter().find(|(known, _)| known == name)?;
            Wire::U64(*id)
        }
        _ => return None,
    };
    Some(Fallback::Value(value))
}

/// The value of a `default = "function"`.
pub(super) fn of_function(name: &'static str) -> Option<Fallback> {
    let value = match name {
        "default_query_version" => Wire::U64(0),
        "default_repo" => Wire::Str("main"),
        "default_return" | "default_return_all" | "default_materialized" => Wire::Bool(true),
        "default_fts_mode" => Wire::Str("and"),
        "default_max_queries" => Wire::U64(50),
        "default_max_dependency_depth" => Wire::U64(10),
        "default_max_execution_time_secs" => Wire::U64(30),
        "default_max_result_size" => Wire::U64(10 * 1024 * 1024),
        "default_max_nesting_depth" => Wire::U64(4),
        "default_max_iterations" => Wire::U64(1000),
        "default_max_total_queries" => Wire::U64(10_000),
        "default_max_total_work" => Wire::U64(1_000_000),
        "default_max_page_size" => Wire::U64(100_000),
        "default_max_offset" => Wire::U64(1_000_000),
        // `SELECT *`: the one unit item, not distinct.
        "default_select" => Wire::Map(vec![
            (Key::Id(0), Wire::Array(vec![Wire::U64(0)])),
            (Key::Id(1), Wire::Bool(false)),
        ]),
        "BatchLimits::default" => return Some(Fallback::Struct("BatchLimits")),
        _ => return None,
    };
    Some(Fallback::Value(value))
}

/// The value a `skip_serializing_if` predicate leaves out.
pub(super) fn skipped(predicate: &str) -> Option<Wire<'static>> {
    Some(match predicate.rsplit_once("::") {
        Some(("Option", "is_none")) => Wire::Nil,
        Some(("Vec", "is_empty")) => Wire::Array(Vec::new()),
        Some(("TMap", "is_empty")) => Wire::Map(Vec::new()),
        Some(("FkAction", "is_no_action")) => enum_default("FkAction")?,
        Some(("Pagination", "is_none")) => enum_default("Pagination")?,
        Some(("Temporal", "is_latest")) => enum_default("Temporal")?,
        Some((_, "not" | "is_false")) => Wire::Bool(false),
        None if predicate == "is_false" => Wire::Bool(false),
        _ => return None,
    })
}

fn enum_default(name: &str) -> Option<Wire<'static>> {
    let (_, id) = ENUM_DEFAULTS.iter().find(|(known, _)| *known == name)?;
    Some(Wire::U64(*id))
}

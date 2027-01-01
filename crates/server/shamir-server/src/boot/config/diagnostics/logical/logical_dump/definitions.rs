use std::collections::BTreeMap;

use anyhow::{anyhow, Result};
use shamir_types::types::value::QueryValue;

pub(crate) const REFUSED_DEFINITION_FAMILIES: [&'static str; 4] =
    ["functions", "validators", "function_folders", "groups"];

/// Refuse definitions tied to the selected database or without a trustworthy
/// owner; folders and groups remain server-global and always refuse.
pub(crate) fn unsupported_definition_owner(
    family: &str,
    row: &QueryValue,
    selected_db: &str,
    database_identities: &BTreeMap<String, String>,
) -> Result<bool> {
    match family {
        "functions" => {
            let Some(identity) = row.get("home_db").and_then(QueryValue::as_str) else {
                return Ok(true);
            };
            Ok(database_identities
                .get(identity)
                .is_none_or(|owner_db| owner_db == selected_db))
        }
        "validators" => validator_affects_database(row, selected_db, database_identities),
        "function_folders" | "groups" => Ok(true),
        _ => Ok(false),
    }
}

fn validator_affects_database(
    row: &QueryValue,
    selected_db: &str,
    database_identities: &BTreeMap<String, String>,
) -> Result<bool> {
    let name = row
        .get("name")
        .and_then(QueryValue::as_str)
        .ok_or_else(|| anyhow!("validator catalogue row has no name"))?;
    if let Some(scoped) = name.strip_prefix("__schema__/") {
        let mut parts = scoped.split('/');
        let (Some(db), Some(repo), Some(table), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Ok(true);
        };
        if db.is_empty() || repo.is_empty() || table.is_empty() {
            return Ok(true);
        }
        return Ok(db == selected_db || !database_identities.values().any(|known| known == db));
    }
    let Some(QueryValue::List(bindings)) = row.get("bound_in") else {
        return Ok(true);
    };
    if bindings.is_empty() {
        return Ok(true);
    }
    let mut affects_selected = false;
    for binding in bindings {
        let Some(reference) = binding.as_str() else {
            return Ok(true);
        };
        let mut parts = reference.split('/');
        let (Some(db), Some(repo), Some(table), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Ok(true);
        };
        if db.is_empty() || repo.is_empty() || table.is_empty() {
            return Ok(true);
        }
        if db == selected_db {
            affects_selected = true;
        } else if !database_identities.values().any(|known| known == db) {
            return Ok(true);
        }
    }
    Ok(affects_selected)
}

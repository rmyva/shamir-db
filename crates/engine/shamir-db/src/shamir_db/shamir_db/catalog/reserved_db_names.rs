use shamir_types::types::value::QueryValue;

use crate::{DbError, DbResult};

/// Names owned at the data-root level: the internal system database, Fjall system catalogue directory, Fjall default repository directory, user directory, server metadata, private cache, counters, audit checkpoint store, token store, active audit log, backup manifest and metadata, bootstrap token, format stamp and its atomic-write temporary, import receipt, restore marker, maintenance lock, wire tables registry, and the two system-store WAL siblings. Leading-dot names are policy entries because wire DDL cannot admit them; they also protect non-wire admission paths. This fixed inventory is separate from generated-shape rules below; generated seed repositories, seed export staging directories, and audit rotation archives are reserved by shape rather than enumerated here.
pub const RESERVED_DB_NAMES: [&str; 22] = [
    "__system__",
    "shamir_db_meta.redb",
    "users",
    "server_meta",
    "cache",
    "counters",
    "audit",
    "audit_checkpoint",
    "api_tokens",
    "audit.log",
    "manifest.json",
    "backup.meta.json",
    "shamir_db_default_main.redb",
    "bootstrap_token.txt",
    "format.stamp",
    ".logical-import-receipt.json",
    ".shamir.lock",
    "wire_tables.mpack",
    "format.stamp.tmp",
    "shamir_db_meta.redb.shamirwal",
    "shamir_db_default_main.redb.shamirwal",
    ".shamir_restore_epoch",
];

fn is_generated_seed_shape(name: &str) -> bool {
    let Some(hash_and_attempt) = name.strip_prefix("seed-") else {
        return false;
    };
    let (hash, attempt) = match hash_and_attempt.split_once("-attempt-") {
        Some((hash, attempt)) => (hash, Some(attempt)),
        None => (hash_and_attempt, None),
    };
    let attempt_is_generated = attempt.is_none_or(|digits| {
        (digits == "0"
            || digits
                .as_bytes()
                .first()
                .is_some_and(|first| (b'1'..=b'9').contains(first)))
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && digits.parse::<u64>().is_ok_and(|value| value < u64::MAX)
    });
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && attempt_is_generated
}

fn is_seed_export_staging_shape(name: &str) -> bool {
    let Some(id) = name.strip_prefix(".seed-") else {
        return false;
    };
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_import_lock_sibling_shape(name: &str) -> bool {
    const SUFFIX: &str = ".import.lock";
    name.len() > SUFFIX.len()
        && name
            .get(name.len() - SUFFIX.len()..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(SUFFIX))
}

fn is_audit_rotation_shape(name: &str) -> bool {
    name.strip_prefix("audit.log.").is_some_and(|suffix| {
        suffix.len() == 20 && suffix.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn is_windows_device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
    ) || matches!(
        stem.to_ascii_uppercase().as_str(),
        "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Exact database spelling `system` names the internal system-store repository (`SYSTEM_REPO`), not the internal database (`SYSTEM_DB_NAME` is `__system__`); only that exact spelling is exempt.
const PORTABLE_NAME_ALLOWLIST: [&str; 1] = ["system"];

/// The rule that refuses `name` for a NEW database (create, rename, restore, import, seed install), as a phrase that follows `database name '<name>'`. Names already on disk are not checked by it at load.
pub fn database_name_refusal_rule(name: &str) -> Option<&'static str> {
    if PORTABLE_NAME_ALLOWLIST.contains(&name) {
        return None;
    }
    if is_reserved_db_name(name) {
        return Some("is reserved by the server");
    }
    if is_windows_device_name(name) {
        return Some("is a Windows device name");
    }
    if name.ends_with(['.', ' ']) {
        return Some("must not end in a dot or space");
    }
    None
}

/// The catalogue name that differs from `name` only by ASCII case; the exact spelling is not a duplicate.
pub(crate) fn database_name_case_duplicate(rows: &[QueryValue], name: &str) -> Option<String> {
    rows.iter()
        .filter_map(|row| row["name"].as_str())
        .find(|existing| *existing != name && existing.eq_ignore_ascii_case(name))
        .map(str::to_owned)
}

pub(crate) fn database_name_duplicate_refusal(name: &str) -> DbError {
    DbError::Validation(format!(
        "database name '{name}' duplicates another database name ignoring ASCII case"
    ))
}

/// Checks a database name by stripping trailing ASCII dots and spaces on every OS and folding ASCII case for the fixed inventory. Generated-shape rules are deliberately separate from that fixed list and match emitted shapes: `seed-` plus 64 lowercase hexadecimal digits, optionally `-attempt-` plus canonical decimal digits (`0` or a nonzero digit followed by digits) below `u64::MAX`; `.seed-` plus 32 lowercase hexadecimal digits; `audit.log.` plus exactly 20 decimal digits; and a nonempty prefix plus `.import.lock` (the suffix is ASCII case-insensitive). Import-lock siblings are generated by `ImportLock` at `target.parent()` as `<target.file_name()>.import.lock`; when that parent is the data root, a database directory with this shape could collide with the lock file. Unicode full case folding is deliberately not used because reserved names are ASCII and folding could equate distinct non-ASCII names; Unicode NFC/NFD forms are not normalized because path joins compare names byte-wise. 8.3 short aliases are not normalized because aliases depend on volume state and 8.3 generation is commonly disabled. Windows device names such as `CON` and `NUL` are not normalized. This is not a general filesystem-name validator: wire DDL name validation accepts a narrower alphabet, and admission requires passing both layers; non-wire admission paths rely on this predicate alone.
pub fn is_reserved_db_name(name: &str) -> bool {
    let normalized = name.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    RESERVED_DB_NAMES.contains(&normalized.as_str())
        || is_generated_seed_shape(name)
        || is_seed_export_staging_shape(name)
        || is_audit_rotation_shape(name)
        || is_import_lock_sibling_shape(name)
}

pub(crate) fn validate_catalogue_db_names(records: &[QueryValue]) -> DbResult<()> {
    for record in records {
        let Some(name) = record["name"].as_str() else {
            continue;
        };
        if name == "__system__" {
            continue;
        }
        if is_reserved_db_name(name) {
            return Err(DbError::Validation(format!(
                "database name '{name}' is reserved by the server; recover by exporting the existing reserved name with the previous release's offline logical-export (for example, --db users), importing with this release into an absent target with --as-db <non-reserved name>, and starting the new server there. A catalogue rename alone does not restore the physical repository path; if export refuses unsupported content, stay on the previous release"
            )));
        }
    }
    Ok(())
}

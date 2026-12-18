//! Strict projection of `replication subscriptions` (design `admin-shell.md`
//! §4.2): the allowlisted 17-field shape check over the typed status reply.
//!
//! Split out of the former `state.rs` (layout limit): this module owns the
//! allowlist table and every per-field shape helper; the command plumbing
//! lives in [`super::command`].

use serde_json::{json, Value};

use shamir_query_types::admin::SeedSubscriptionLiveStatus;
use shamir_query_types::read::{QueryRecord, QueryResult, TypedReplyDto};
use shamir_types::types::value::QueryValue;

use crate::shell::output::{value, ShellError};

use super::command::single_direct_value;
/// Allowlisted fields of one `replication subscriptions` entry (design
/// §4.2: identities, state, local consistent version, bookmarks, gap
/// endpoints). Anything else the peer emits — including raw
/// `status_message`, `last_terminal_reason` and source path fields — is
/// dropped, never projected raw.
const SUBSCRIPTION_FIELDS: &[&str] = &[
    "db",
    "repo",
    "name",
    "state",
    "installation_state",
    "recorded_identity",
    "observed_identity",
    "upstream_bookmark",
    "next_pull_version",
    "local_consistent_version",
    "certified_gap_first",
    "certified_gap_through",
    "artifact_digest",
    "source_lineage_id",
    "source_history_epoch",
    "seed_source_version",
    "local_baseline_version",
];

/// Width of a lineage id on the admin surface: `RepoIdentity::lineage_id`
/// is `[u8; 16]` (`shamir-engine-repo` `meta/repo_identity.rs:36`), which
/// serializes as a 16-element msgpack array of non-negative integers
/// (`execute/core/helpers.rs::to_qv`).
const LINEAGE_ID_BYTES: usize = 16;

/// STRICT projection of `replication subscriptions`: the result must be
/// exactly one direct map with exactly the `subscriptions` list; each entry
/// must be a map and is re-projected through the typed per-field shape
/// check with ONLY the [`SUBSCRIPTION_FIELDS`] allowlist. No raw server
/// `QueryValue` map projection: unknown peer fields (raw `status_message`,
/// terminal reasons, source paths) are dropped, and a value whose SHAPE
/// does not match the engine's own record is the typed `Server` refusal
/// rather than data — the offending value is never echoed.
pub(in crate::shell) fn project_subscriptions(result: &QueryResult) -> Result<Value, ShellError> {
    let qv = subscription_projection_input(result)?;
    let QueryValue::Map(fields) = qv else {
        return Err(ShellError::Server);
    };
    if fields.len() != 1 {
        return Err(ShellError::Server);
    }
    let QueryValue::List(entries) = fields.get("subscriptions").ok_or(ShellError::Server)? else {
        return Err(ShellError::Server);
    };
    let mut projected = Vec::with_capacity(entries.len());
    for entry in entries {
        let QueryValue::Map(entry_fields) = entry else {
            return Err(ShellError::Server);
        };
        let mut item = serde_json::Map::new();
        for field in SUBSCRIPTION_FIELDS {
            if let Some(element) = entry_fields.get(*field) {
                item.insert((*field).to_string(), subscription_field(field, element)?);
            }
        }
        projected.push(Value::Object(item));
    }
    Ok(json!({ "subscriptions": projected }))
}

/// The projection input of `replication subscriptions`: the legacy named
/// Direct record, or — the S8 parity path — the typed reply-record ID 8,
/// whose VALIDATED public named projection (the strict named serialization
/// of the decoded envelope, never raw DTO JSON) feeds the SAME 17-field
/// allowlist projector. Any other record shape is the typed `Server`
/// refusal.
fn subscription_projection_input(result: &QueryResult) -> Result<QueryValue, ShellError> {
    if let [QueryRecord::TypedReply(boxed)] = result.records.as_slice() {
        if let TypedReplyDto::SeedRepositoryStatusLive(envelope) = &**boxed {
            return typed_status_value(envelope);
        }
    }
    let qv = single_direct_value(result)?;
    Ok(qv.clone())
}

/// Directly projects the typed status envelope into the shell's display values.
fn typed_status_value(envelope: &SeedSubscriptionLiveStatus) -> Result<QueryValue, ShellError> {
    let subscriptions = envelope
        .subscriptions
        .iter()
        .map(|row| match row {
            shamir_query_types::admin::SeedStatusRow::Repository(row) => {
                let mut fields = shamir_collections::new_map();
                fields.insert(String::from("db"), QueryValue::Str(row.db.clone()));
                fields.insert(String::from("repo"), QueryValue::Str(row.repo.clone()));
                fields.insert(String::from("name"), QueryValue::Str(row.name.clone()));
                fields.insert(String::from("state"), QueryValue::Str(row.state.clone()));
                fields.insert(
                    String::from("installation_state"),
                    QueryValue::Str(
                        match row.installation_state {
                            shamir_query_types::admin::SeedInstallationState::Ordinary => {
                                "ordinary"
                            }
                            shamir_query_types::admin::SeedInstallationState::Installing => {
                                "installing"
                            }
                            shamir_query_types::admin::SeedInstallationState::Complete => {
                                "complete"
                            }
                        }
                        .to_owned(),
                    ),
                );
                fields.insert(
                    String::from("recorded_identity"),
                    identity_value(row.recorded_identity.as_ref()),
                );
                fields.insert(
                    String::from("observed_identity"),
                    identity_value(row.observed_identity.as_ref()),
                );
                fields.insert(
                    String::from("upstream_bookmark"),
                    optional_version_value(row.upstream_bookmark),
                );
                fields.insert(
                    String::from("next_pull_version"),
                    optional_version_value(row.next_pull_version),
                );
                fields.insert(
                    String::from("local_consistent_version"),
                    optional_version_value(row.local_consistent_version),
                );
                fields.insert(
                    String::from("certified_gap_first"),
                    optional_version_value(row.certified_gap_first),
                );
                fields.insert(
                    String::from("certified_gap_through"),
                    optional_version_value(row.certified_gap_through),
                );
                fields.insert(
                    String::from("artifact_digest"),
                    optional_text_value(row.artifact_digest.as_deref()),
                );
                fields.insert(
                    String::from("source_lineage_id"),
                    optional_lineage_value(row.source_lineage_id.as_ref()),
                );
                fields.insert(
                    String::from("source_history_epoch"),
                    optional_version_value(row.source_history_epoch),
                );
                QueryValue::Map(fields)
            }
            shamir_query_types::admin::SeedStatusRow::Catalogue(row) => row.fields().clone(),
        })
        .collect();
    let mut fields = shamir_collections::new_map();
    fields.insert(
        String::from("subscriptions"),
        QueryValue::List(subscriptions),
    );
    Ok(QueryValue::Map(fields))
}

fn optional_version_value(value: Option<u64>) -> QueryValue {
    value.map_or(QueryValue::Null, |value| {
        i64::try_from(value).map_or_else(|_| QueryValue::Str(value.to_string()), QueryValue::Int)
    })
}

fn optional_text_value(value: Option<&str>) -> QueryValue {
    value.map_or(QueryValue::Null, |value| QueryValue::Str(value.to_owned()))
}

fn optional_lineage_value(value: Option<&[u8; LINEAGE_ID_BYTES]>) -> QueryValue {
    value.map_or(QueryValue::Null, |bytes| {
        QueryValue::List(
            bytes
                .iter()
                .map(|byte| QueryValue::Int(i64::from(*byte)))
                .collect(),
        )
    })
}

fn identity_value(value: Option<&shamir_query_types::admin::SeedLineageIdentity>) -> QueryValue {
    let Some(value) = value else {
        return QueryValue::Null;
    };
    let mut fields = shamir_collections::new_map();
    fields.insert(
        String::from("lineage_id"),
        optional_lineage_value(Some(&value.lineage_id)),
    );
    fields.insert(
        String::from("history_epoch"),
        optional_version_value(Some(value.history_epoch)),
    );
    QueryValue::Map(fields)
}

/// ONE table keyed on the allowlisted field name: the typed shape of every
/// projected subscription value. The shapes are the engine's own record
/// (`shamir-db` `execute/replication_seed/status.rs`): `recorded_identity`
/// / `observed_identity` are `Option<RepoIdentity>`, the bookmark / version
/// / gap fields are `Option<u64>`, `source_lineage_id` is an optional
/// `[u8; 16]`, and the name / state fields are strings (see each helper).
/// A name that is in [`SUBSCRIPTION_FIELDS`] but has no arm here is a
/// deliberate decision point: it is refused instead of silently rendered.
fn subscription_field(field: &str, element: &QueryValue) -> Result<Value, ShellError> {
    match field {
        "recorded_identity" => identity_field(element),
        "observed_identity" => identity_field(element),
        "source_lineage_id" => lineage_field(element),
        "upstream_bookmark" => version_field(element),
        "next_pull_version" => version_field(element),
        "local_consistent_version" => version_field(element),
        "certified_gap_first" => version_field(element),
        "certified_gap_through" => version_field(element),
        "seed_source_version" => version_field(element),
        "local_baseline_version" => version_field(element),
        "source_history_epoch" => version_field(element),
        "db" | "repo" | "name" | "state" | "installation_state" => text_field(element),
        // Observed in `replication_seed/status.rs:85-96`: the engine seeds
        // `artifact_digest` as `Null` and replaces it with a string ONLY
        // when a seed-install receipt exists, so both shapes are real.
        "artifact_digest" => optional_text_field(element),
        _ => Err(ShellError::Server),
    }
}

/// `Option<RepoIdentity>` → `Null`, or a map with EXACTLY `lineage_id`
/// (16 non-negative integers) and `history_epoch` (PRESENT and a
/// non-negative version leaf — the engine always emits a number there,
/// never `Null`). Extra nested fields are a shape mismatch, not data.
fn identity_field(element: &QueryValue) -> Result<Value, ShellError> {
    match element {
        QueryValue::Null => Ok(Value::Null),
        QueryValue::Map(fields) => {
            let Some(lineage) = fields.get("lineage_id") else {
                return Err(ShellError::Server);
            };
            let Some(epoch) = fields.get("history_epoch") else {
                return Err(ShellError::Server);
            };
            if fields.len() != 2
                || !is_optional_version(epoch)
                || matches!(epoch, QueryValue::Null)
                || !is_lineage_id(lineage)
            {
                return Err(ShellError::Server);
            }
            render_field(element)
        }
        _ => Err(ShellError::Server),
    }
}

/// `Option<[u8; 16]>` → `Null`, or exactly 16 integer bytes
/// (`0..=255`).
fn lineage_field(element: &QueryValue) -> Result<Value, ShellError> {
    match element {
        QueryValue::Null => Ok(Value::Null),
        _ if is_lineage_id(element) => render_field(element),
        _ => Err(ShellError::Server),
    }
}

/// One version / epoch / bookmark leaf as the batch wire delivers it, for
/// a value the engine types as `u64`:
/// - `Null` (absent);
/// - a non-negative `Int` — the engine emits a small non-negative integer
///   as `Int`;
/// - a `QueryValue::Big` (the in-process engine shape) whose value is a
///   real `u64` (`0..=u64::MAX`), since a version is a `u64` and a larger
///   `Big` can never become one;
/// - canonical decimal text strictly above `i64::MAX` — the encoder emits
///   exactly that text for a `u64` above `i64::MAX`, while anything that
///   fits in an `i64` is emitted as `Int`.
///
/// Arbitrary text is NOT that shape: `"abc"`, `"7"`, `"007"`, `"+1"`,
/// `" 7"`, `"7 "`, `"-1"` and anything above `u64::MAX` are refused.
pub(in crate::shell) fn is_optional_version(element: &QueryValue) -> bool {
    match element {
        QueryValue::Null | QueryValue::Int(0..) => true,
        QueryValue::Big(value) => u64::try_from(value).is_ok(),
        QueryValue::Str(text) => text
            .parse::<u64>()
            .is_ok_and(|parsed| parsed > i64::MAX as u64 && parsed.to_string() == *text),
        _ => false,
    }
}

/// `Option<u64>` version / bookmark / gap endpoint → `Null` or a
/// non-negative version leaf ([`is_optional_version`]).
fn version_field(element: &QueryValue) -> Result<Value, ShellError> {
    if is_optional_version(element) {
        render_field(element)
    } else {
        Err(ShellError::Server)
    }
}

fn text_field(element: &QueryValue) -> Result<Value, ShellError> {
    match element {
        QueryValue::Str(_) => render_field(element),
        _ => Err(ShellError::Server),
    }
}

fn optional_text_field(element: &QueryValue) -> Result<Value, ShellError> {
    match element {
        QueryValue::Null | QueryValue::Str(_) => render_field(element),
        _ => Err(ShellError::Server),
    }
}

/// A lineage id is a list of exactly [`LINEAGE_ID_BYTES`] integers, each a
/// real byte (`0..=255`): a `[u8; 16]` through the engine's `to_qv` can
/// never carry `256`, so such a leaf is a shape mismatch.
fn is_lineage_id(element: &QueryValue) -> bool {
    match element {
        QueryValue::List(items) => {
            items.len() == LINEAGE_ID_BYTES
                && items
                    .iter()
                    .all(|item| matches!(item, QueryValue::Int(0..=255)))
        }
        _ => false,
    }
}

/// Render an already shape-checked value through the v1 conventions
/// (decimal strings for integers, sanitized strings); a projection refusal
/// here can only be a depth overrun, reported as the typed `Server` shape
/// refusal.
fn render_field(element: &QueryValue) -> Result<Value, ShellError> {
    value(element).map_err(|_| ShellError::Server)
}

//! Named-mode codec for [`DbResponse`] (FW-3 companion module).
//!
//! Replaces the previous hand-written `serde(remote = "DbResponse")`
//! mirror (rejected by the wire scanner) with an explicit
//! implementation of the derive-equivalent named form: an internally
//! tagged map `{"kind": "<snake_case variant>", <fields inlined>}`,
//! byte fields emitted as msgpack `bin` via
//! [`BytesWire`]. Reachable only when wire mode is OFF; the numeric
//! grammar never routes here (`db_response_codec` dispatches).

use std::io::Cursor;

use rmpv::Value;
use serde::{Deserialize as _, Serialize};

use super::DbResponse;

/// Tag member name of the named form (mirrors `tag = "kind"`).
const KIND_TAG: &str = "kind";

/// Serializes a byte slice as msgpack `bin` (plain newtype, not a helper
/// attribute) so named-mode byte fields keep their `bin` wire shape.
struct BytesWire<'a>(&'a [u8]);

impl Serialize for BytesWire<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

/// Convert one field value to an `rmpv` node through its own named-mode
/// serialization, preserving values and marker types. Structs are encoded
/// as msgpack maps (`with_struct_map`, the named form previously produced
/// by `to_vec_named`), so nested structs stay field-named and internally
/// tagged newtype content stays inlinable.
fn field_value<T: Serialize + ?Sized>(value: &T) -> Result<Value, String> {
    let mut bytes = Vec::new();
    {
        let mut serializer = rmp_serde::Serializer::new(&mut bytes).with_struct_map();
        value
            .serialize(&mut serializer)
            .map_err(|error| error.to_string())?;
    }
    rmpv::decode::read_value(&mut Cursor::new(bytes)).map_err(|error| error.to_string())
}

fn tag(name: &str) -> (Value, Value) {
    (Value::from(KIND_TAG), Value::from(name))
}

/// Named map for one variant: the tag plus the inlined fields (or the
/// inlined content map of a newtype variant, matching serde's internally
/// tagged serialization).
fn named_map(value: &DbResponse) -> Result<Value, String> {
    let entries = match value {
        DbResponse::Pong => vec![tag("pong")],
        DbResponse::VisibilityObserved {
            version,
            visibility,
        } => vec![
            tag("visibility_observed"),
            (Value::from("version"), field_value(version)?),
            (Value::from("visibility"), field_value(visibility)?),
        ],
        DbResponse::AsOfVisibilityTimeout {
            fault,
            requested,
            visible_through,
            blocking_version,
        } => vec![
            tag("as_of_visibility_timeout"),
            (Value::from("fault"), field_value(fault)?),
            (Value::from("requested"), field_value(requested)?),
            (
                Value::from("visible_through"),
                field_value(visible_through)?,
            ),
            (
                Value::from("blocking_version"),
                field_value(blocking_version)?,
            ),
        ],
        DbResponse::Batch { response } => vec![
            tag("batch"),
            (Value::from("response"), field_value(response)?),
        ],
        DbResponse::UserCreated { name, user_id } => vec![
            tag("user_created"),
            (Value::from("name"), field_value(name)?),
            (Value::from("user_id"), field_value(&BytesWire(user_id))?),
        ],
        DbResponse::SuperuserSet { user, on } => vec![
            tag("superuser_set"),
            (Value::from("user"), field_value(user)?),
            (Value::from("on"), field_value(on)?),
        ],
        DbResponse::ReplicatorSet { user, on } => vec![
            tag("replicator_set"),
            (Value::from("user"), field_value(user)?),
            (Value::from("on"), field_value(on)?),
        ],
        DbResponse::ApiTokenCreated(inner) => inlined_newtype("api_token_created", inner)?,
        DbResponse::ApiTokensListed { tokens } => vec![
            tag("api_tokens_listed"),
            (Value::from("tokens"), field_value(tokens)?),
        ],
        DbResponse::ApiTokenRevoked => vec![tag("api_token_revoked")],
        DbResponse::ApiUserTokensRevoked { count } => vec![
            tag("api_user_tokens_revoked"),
            (Value::from("count"), field_value(count)?),
        ],
        DbResponse::ActivityPage { page } => vec![
            tag("activity_page"),
            (Value::from("page"), field_value(page)?),
        ],
        DbResponse::ShapeStatsPage { page } => vec![
            tag("shape_stats_page"),
            (Value::from("page"), field_value(page)?),
        ],
        DbResponse::ShapeStatsReset => vec![tag("shape_stats_reset")],
        DbResponse::Error { fault } => {
            vec![tag("error"), (Value::from("fault"), field_value(fault)?)]
        }
        DbResponse::TxOpened {
            tx_handle,
            snapshot_version,
            isolation,
        } => vec![
            tag("tx_opened"),
            (Value::from("tx_handle"), field_value(tx_handle)?),
            (
                Value::from("snapshot_version"),
                field_value(snapshot_version)?,
            ),
            (Value::from("isolation"), field_value(isolation)?),
        ],
        DbResponse::TxBatch { response } => vec![
            tag("tx_batch"),
            (Value::from("response"), field_value(response)?),
        ],
        DbResponse::TxCommitted { transaction } => vec![
            tag("tx_committed"),
            (Value::from("transaction"), field_value(transaction)?),
        ],
        DbResponse::TxRolledBack { tx_handle } => vec![
            tag("tx_rolled_back"),
            (Value::from("tx_handle"), field_value(tx_handle)?),
        ],
        DbResponse::Repl(inner) => inlined_newtype("repl", inner)?,
        DbResponse::ChangePasswordChallenge {
            server_nonce_cp,
            salt,
            kdf_memory_kb,
            kdf_time,
            kdf_parallelism,
            kdf_argon2_version,
        } => vec![
            tag("change_password_challenge"),
            (
                Value::from("server_nonce_cp"),
                field_value(&BytesWire(server_nonce_cp))?,
            ),
            (Value::from("salt"), field_value(&BytesWire(salt))?),
            (Value::from("kdf_memory_kb"), field_value(kdf_memory_kb)?),
            (Value::from("kdf_time"), field_value(kdf_time)?),
            (
                Value::from("kdf_parallelism"),
                field_value(kdf_parallelism)?,
            ),
            (
                Value::from("kdf_argon2_version"),
                field_value(kdf_argon2_version)?,
            ),
        ],
        DbResponse::ChangePasswordOk => vec![tag("change_password_ok")],
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => vec![
            tag("cursor_page"),
            (Value::from("cursor_id"), field_value(cursor_id)?),
            (Value::from("page"), field_value(page)?),
            (Value::from("has_more"), field_value(has_more)?),
        ],
        DbResponse::CursorClosed { cursor_id } => vec![
            tag("cursor_closed"),
            (Value::from("cursor_id"), field_value(cursor_id)?),
        ],
        DbResponse::DdlOpStatus { status } => vec![
            tag("ddl_op_status"),
            (Value::from("status"), field_value(status)?),
        ],
        DbResponse::CancelOutcome { outcome } => vec![
            tag("cancel_outcome"),
            (Value::from("outcome"), field_value(outcome)?),
        ],
        DbResponse::Status { status } => {
            vec![tag("status"), (Value::from("status"), field_value(status)?)]
        }
        DbResponse::Record { record } => {
            vec![tag("record"), (Value::from("record"), field_value(record)?)]
        }
    };
    Ok(Value::Map(entries))
}

/// Internally tagged newtype variant: the tag followed by the inner
/// value's own map entries. Non-map content cannot carry an internal tag
/// (same refusal as serde's tagged serialization).
fn inlined_newtype(name: &str, inner: &impl Serialize) -> Result<Vec<(Value, Value)>, String> {
    match field_value(inner)? {
        Value::Map(entries) => {
            let mut all = Vec::with_capacity(entries.len() + 1);
            all.push(tag(name));
            all.extend(entries);
            Ok(all)
        }
        _ => Err(format!(
            "named kind {name} cannot inline non-map newtype content"
        )),
    }
}

pub(super) fn serialize_named<S: serde::Serializer>(
    value: &DbResponse,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let map = named_map(value).map_err(serde::ser::Error::custom)?;
    map.serialize(serializer)
}

/// Fixed generic failure text; never echoes buffered content.
const NAMED_DECODE_FAILED: &str = "named response decode failed";

pub(super) fn deserialize_named<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<DbResponse, D::Error> {
    let raw = Value::deserialize(deserializer)?;
    let Value::Map(entries) = raw else {
        return Err(serde::de::Error::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ));
    };
    let mut kind: Option<String> = None;
    let mut rest: Vec<(Value, Value)> = Vec::new();
    for (key, value) in entries {
        match key.as_str() {
            Some(name) if name == KIND_TAG => {
                let Value::String(name) = value else {
                    return Err(serde::de::Error::custom("named tag must be a string"));
                };
                let Some(name) = name.as_str() else {
                    return Err(serde::de::Error::custom("named tag must be UTF-8"));
                };
                if kind.replace(name.to_owned()).is_some() {
                    return Err(serde::de::Error::custom("duplicate named tag"));
                }
            }
            _ => rest.push((key, value)),
        }
    }
    let Some(kind) = kind else {
        return Err(serde::de::Error::custom("missing named tag"));
    };
    // Re-encode the post-tag entries as one map and hand them to the
    // variant payload readers. Fixed diagnostics only: no buffered bytes
    // are echoed back.
    let mut payload_bytes = Vec::new();
    rmpv::encode::write_value(&mut payload_bytes, &Value::Map(rest))
        .map_err(|_| serde::de::Error::custom(NAMED_DECODE_FAILED))?;
    let bytes = &payload_bytes;
    match kind.as_str() {
        "pong" => Ok(DbResponse::Pong),
        "api_token_revoked" => Ok(DbResponse::ApiTokenRevoked),
        "shape_stats_reset" => Ok(DbResponse::ShapeStatsReset),
        "change_password_ok" => Ok(DbResponse::ChangePasswordOk),
        "api_token_created" => {
            rmp_serde::from_slice::<crate::auth::token_admin::CreatedApiToken>(bytes)
                .map(DbResponse::ApiTokenCreated)
                .map_err(|_| serde::de::Error::custom(NAMED_DECODE_FAILED))
        }
        "repl" => rmp_serde::from_slice::<super::ReplResponse>(bytes)
            .map(DbResponse::Repl)
            .map_err(|_| serde::de::Error::custom(NAMED_DECODE_FAILED)),
        "error" => {
            #[derive(serde::Deserialize)]
            struct FaultPayload {
                fault: Box<crate::wire::WireFault>,
            }
            rmp_serde::from_slice::<FaultPayload>(bytes)
                .map(|payload| DbResponse::Error {
                    fault: payload.fault,
                })
                .map_err(|_| serde::de::Error::custom(NAMED_DECODE_FAILED))
        }
        other => {
            super::db_response_codec::decode_payload(other, bytes).map_err(serde::de::Error::custom)
        }
    }
}

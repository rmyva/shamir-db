//! Hand-written [`super::DbResponse`] WireCodec (FW-3, FK1 §A.15).
//!
//! Extracted verbatim from `db_message.rs` — a private path module
//! (`#[path = "preflight/reply/db_response_codec.rs"]` in
//! `db_message.rs`) with no visibility, dependency, or logic changes.
//! The named form is implemented in the sibling
//! `db_response_named` module (no `serde(remote)` mirror, no
//! `serde_bytes` helper attributes); its payload reads go through
//! [`decode_payload`] below.

use super::{
    ActivityPage, ApiTokenView, BatchResponse, CancelOutcome, CursorId, DbResponse, OperatorStatus,
    QueryRecord, QueryResult, ReplResponse, ShapeStatsPage, TransactionInfo, VisibilityState,
};

use serde::ser::SerializeMap as _;

// Numeric mode replicates the derived external enum form for every
// non-`Error` variant and encodes `Error` flat: `{14: <WireFault>}` (no
// inner payload map). Byte fields serialize through `serde_bytes::Bytes`
// (a plain type, not a helper attribute) so they are emitted as msgpack
// `bin`. All helper types below are private; no visibility, dependency,
// or `#[allow]` changes.

#[derive(serde::Serialize)]
struct __WireCodecDbResponseVisibilityObservedRef<'__wire_codec> {
    version: &'__wire_codec u64,
    visibility: &'__wire_codec VisibilityState,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseVisibilityObservedPayload {
    version: u64,
    visibility: VisibilityState,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseAsOfVisibilityTimeoutRef<'__wire_codec> {
    fault: &'__wire_codec crate::wire::WireFault,
    requested: &'__wire_codec u64,
    visible_through: &'__wire_codec u64,
    blocking_version: &'__wire_codec u64,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseAsOfVisibilityTimeoutPayload {
    fault: Box<crate::wire::WireFault>,
    requested: u64,
    visible_through: u64,
    blocking_version: u64,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseBatchRef<'__wire_codec> {
    response: &'__wire_codec BatchResponse,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseBatchPayload {
    response: BatchResponse,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseUserCreatedRef<'__wire_codec> {
    name: &'__wire_codec String,
    user_id: &'__wire_codec serde_bytes::Bytes,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseUserCreatedPayload {
    name: String,
    user_id: serde_bytes::ByteBuf,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseSuperuserSetRef<'__wire_codec> {
    user: &'__wire_codec String,
    on: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseSuperuserSetPayload {
    user: String,
    on: bool,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseReplicatorSetRef<'__wire_codec> {
    user: &'__wire_codec String,
    on: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseReplicatorSetPayload {
    user: String,
    on: bool,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseApiTokensListedRef<'__wire_codec> {
    tokens: &'__wire_codec Vec<ApiTokenView>,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseApiTokensListedPayload {
    tokens: Vec<ApiTokenView>,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseApiUserTokensRevokedRef<'__wire_codec> {
    count: &'__wire_codec u64,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseApiUserTokensRevokedPayload {
    count: u64,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseActivityPageRef<'__wire_codec> {
    page: &'__wire_codec ActivityPage,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseActivityPagePayload {
    page: ActivityPage,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseShapeStatsPageRef<'__wire_codec> {
    page: &'__wire_codec ShapeStatsPage,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseShapeStatsPagePayload {
    page: ShapeStatsPage,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseTxOpenedRef<'__wire_codec> {
    tx_handle: &'__wire_codec u64,
    snapshot_version: &'__wire_codec u64,
    isolation: &'__wire_codec String,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseTxOpenedPayload {
    tx_handle: u64,
    snapshot_version: u64,
    isolation: String,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseTxBatchRef<'__wire_codec> {
    response: &'__wire_codec BatchResponse,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseTxBatchPayload {
    response: BatchResponse,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseTxCommittedRef<'__wire_codec> {
    transaction: &'__wire_codec TransactionInfo,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseTxCommittedPayload {
    transaction: TransactionInfo,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseTxRolledBackRef<'__wire_codec> {
    tx_handle: &'__wire_codec u64,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseTxRolledBackPayload {
    tx_handle: u64,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseChangePasswordChallengeRef<'__wire_codec> {
    server_nonce_cp: &'__wire_codec serde_bytes::Bytes,
    salt: &'__wire_codec serde_bytes::Bytes,
    kdf_memory_kb: &'__wire_codec u32,
    kdf_time: &'__wire_codec u32,
    kdf_parallelism: &'__wire_codec u32,
    kdf_argon2_version: &'__wire_codec u8,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseChangePasswordChallengePayload {
    server_nonce_cp: serde_bytes::ByteBuf,
    salt: serde_bytes::ByteBuf,
    kdf_memory_kb: u32,
    kdf_time: u32,
    kdf_parallelism: u32,
    kdf_argon2_version: u8,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseCursorPageRef<'__wire_codec> {
    cursor_id: &'__wire_codec CursorId,
    page: &'__wire_codec QueryResult,
    has_more: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseCursorPagePayload {
    cursor_id: CursorId,
    page: Box<QueryResult>,
    has_more: bool,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseCursorClosedRef<'__wire_codec> {
    cursor_id: &'__wire_codec CursorId,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseCursorClosedPayload {
    cursor_id: CursorId,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseDdlOpStatusRef<'__wire_codec> {
    status: &'__wire_codec Option<crate::read::DdlOpStatus>,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseDdlOpStatusPayload {
    status: Option<crate::read::DdlOpStatus>,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseCancelOutcomeRef<'__wire_codec> {
    outcome: &'__wire_codec CancelOutcome,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseCancelOutcomePayload {
    outcome: CancelOutcome,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseStatusRef<'__wire_codec> {
    status: &'__wire_codec OperatorStatus,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseStatusPayload {
    status: OperatorStatus,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseRecordRef<'__wire_codec> {
    record: &'__wire_codec QueryRecord,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseRecordPayload {
    record: QueryRecord,
}

impl serde::Serialize for DbResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return super::db_response_named::serialize_named(self, serializer);
        }
        match self {
            Self::Pong => serializer.serialize_u64(0),
            Self::VisibilityObserved {
                version,
                visibility,
            } => {
                let payload = __WireCodecDbResponseVisibilityObservedRef {
                    version,
                    visibility,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&1u64, &payload)?;
                map.end()
            }
            Self::AsOfVisibilityTimeout {
                fault,
                requested,
                visible_through,
                blocking_version,
            } => {
                let payload = __WireCodecDbResponseAsOfVisibilityTimeoutRef {
                    fault,
                    requested,
                    visible_through,
                    blocking_version,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&2u64, &payload)?;
                map.end()
            }
            Self::Batch { response } => {
                let payload = __WireCodecDbResponseBatchRef { response };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&3u64, &payload)?;
                map.end()
            }
            Self::UserCreated { name, user_id } => {
                let payload = __WireCodecDbResponseUserCreatedRef {
                    name,
                    user_id: serde_bytes::Bytes::new(user_id),
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&4u64, &payload)?;
                map.end()
            }
            Self::SuperuserSet { user, on } => {
                let payload = __WireCodecDbResponseSuperuserSetRef { user, on };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&5u64, &payload)?;
                map.end()
            }
            Self::ReplicatorSet { user, on } => {
                let payload = __WireCodecDbResponseReplicatorSetRef { user, on };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&6u64, &payload)?;
                map.end()
            }
            Self::ApiTokenCreated(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&7u64, value)?;
                map.end()
            }
            Self::ApiTokensListed { tokens } => {
                let payload = __WireCodecDbResponseApiTokensListedRef { tokens };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&8u64, &payload)?;
                map.end()
            }
            Self::ApiTokenRevoked => serializer.serialize_u64(9),
            Self::ApiUserTokensRevoked { count } => {
                let payload = __WireCodecDbResponseApiUserTokensRevokedRef { count };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&10u64, &payload)?;
                map.end()
            }
            Self::ActivityPage { page } => {
                let payload = __WireCodecDbResponseActivityPageRef { page };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&11u64, &payload)?;
                map.end()
            }
            Self::ShapeStatsPage { page } => {
                let payload = __WireCodecDbResponseShapeStatsPageRef { page };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&12u64, &payload)?;
                map.end()
            }
            Self::ShapeStatsReset => serializer.serialize_u64(13),
            // FW-3 (FK1 §A.15): flat external form — `{14: <WireFault>}` —
            // not the derived `{14: {fault: <WireFault>}}` wrapper.
            Self::Error { fault } => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&14u64, fault)?;
                map.end()
            }
            Self::TxOpened {
                tx_handle,
                snapshot_version,
                isolation,
            } => {
                let payload = __WireCodecDbResponseTxOpenedRef {
                    tx_handle,
                    snapshot_version,
                    isolation,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&15u64, &payload)?;
                map.end()
            }
            Self::TxBatch { response } => {
                let payload = __WireCodecDbResponseTxBatchRef { response };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&16u64, &payload)?;
                map.end()
            }
            Self::TxCommitted { transaction } => {
                let payload = __WireCodecDbResponseTxCommittedRef { transaction };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&17u64, &payload)?;
                map.end()
            }
            Self::TxRolledBack { tx_handle } => {
                let payload = __WireCodecDbResponseTxRolledBackRef { tx_handle };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&18u64, &payload)?;
                map.end()
            }
            Self::Repl(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&19u64, value)?;
                map.end()
            }
            Self::ChangePasswordChallenge {
                server_nonce_cp,
                salt,
                kdf_memory_kb,
                kdf_time,
                kdf_parallelism,
                kdf_argon2_version,
            } => {
                let payload = __WireCodecDbResponseChangePasswordChallengeRef {
                    server_nonce_cp: serde_bytes::Bytes::new(server_nonce_cp),
                    salt: serde_bytes::Bytes::new(salt),
                    kdf_memory_kb,
                    kdf_time,
                    kdf_parallelism,
                    kdf_argon2_version,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&20u64, &payload)?;
                map.end()
            }
            Self::ChangePasswordOk => serializer.serialize_u64(21),
            Self::CursorPage {
                cursor_id,
                page,
                has_more,
            } => {
                let payload = __WireCodecDbResponseCursorPageRef {
                    cursor_id,
                    page,
                    has_more,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&22u64, &payload)?;
                map.end()
            }
            Self::CursorClosed { cursor_id } => {
                let payload = __WireCodecDbResponseCursorClosedRef { cursor_id };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&23u64, &payload)?;
                map.end()
            }
            Self::DdlOpStatus { status } => {
                let payload = __WireCodecDbResponseDdlOpStatusRef { status };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&24u64, &payload)?;
                map.end()
            }
            Self::CancelOutcome { outcome } => {
                let payload = __WireCodecDbResponseCancelOutcomeRef { outcome };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&25u64, &payload)?;
                map.end()
            }
            Self::Status { status } => {
                let payload = __WireCodecDbResponseStatusRef { status };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&26u64, &payload)?;
                map.end()
            }
            Self::Record { record } => {
                let payload = __WireCodecDbResponseRecordRef { record };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&27u64, &payload)?;
                map.end()
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for DbResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return super::db_response_named::deserialize_named(deserializer);
        }
        struct Id(u64);
        impl<'de> serde::Deserialize<'de> for Id {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> serde::de::Visitor<'de> for V {
                    type Value = Id;
                    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                        f.write_str("unsigned enum identifier")
                    }
                    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Id, E> {
                        Ok(Id(id))
                    }
                }
                serde::Deserializer::deserialize_identifier(d, V)
            }
        }
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = DbResponse;
            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("unsigned enum id or one-entry map")
            }
            fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                match id {
                    0 => Ok(DbResponse::Pong),
                    9 => Ok(DbResponse::ApiTokenRevoked),
                    13 => Ok(DbResponse::ShapeStatsReset),
                    21 => Ok(DbResponse::ChangePasswordOk),
                    1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 10 | 11 | 12 | 14 | 15 | 16 | 17 | 18 | 19
                    | 20 | 22 | 23 | 24 | 25 | 26 | 27 => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                    )),
                    _ => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }
            }
            fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let id = map
                    .next_key::<Id>()?
                    .ok_or_else(|| {
                        serde::de::Error::custom(
                            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                        )
                    })?
                    .0;
                let value = match id {
                    0 => map.next_value::<()>().map(|()| DbResponse::Pong),
                    1 => map
                        .next_value::<__WireCodecDbResponseVisibilityObservedPayload>()
                        .map(|payload| DbResponse::VisibilityObserved {
                            version: payload.version,
                            visibility: payload.visibility,
                        }),
                    2 => map
                        .next_value::<__WireCodecDbResponseAsOfVisibilityTimeoutPayload>()
                        .map(|payload| DbResponse::AsOfVisibilityTimeout {
                            fault: payload.fault,
                            requested: payload.requested,
                            visible_through: payload.visible_through,
                            blocking_version: payload.blocking_version,
                        }),
                    3 => map
                        .next_value::<__WireCodecDbResponseBatchPayload>()
                        .map(|payload| DbResponse::Batch {
                            response: payload.response,
                        }),
                    4 => map
                        .next_value::<__WireCodecDbResponseUserCreatedPayload>()
                        .map(|payload| DbResponse::UserCreated {
                            name: payload.name,
                            user_id: payload.user_id.into_vec(),
                        }),
                    5 => map
                        .next_value::<__WireCodecDbResponseSuperuserSetPayload>()
                        .map(|payload| DbResponse::SuperuserSet {
                            user: payload.user,
                            on: payload.on,
                        }),
                    6 => map
                        .next_value::<__WireCodecDbResponseReplicatorSetPayload>()
                        .map(|payload| DbResponse::ReplicatorSet {
                            user: payload.user,
                            on: payload.on,
                        }),
                    7 => map
                        .next_value::<crate::auth::token_admin::CreatedApiToken>()
                        .map(DbResponse::ApiTokenCreated),
                    8 => map
                        .next_value::<__WireCodecDbResponseApiTokensListedPayload>()
                        .map(|payload| DbResponse::ApiTokensListed {
                            tokens: payload.tokens,
                        }),
                    9 => map.next_value::<()>().map(|()| DbResponse::ApiTokenRevoked),
                    10 => map
                        .next_value::<__WireCodecDbResponseApiUserTokensRevokedPayload>()
                        .map(|payload| DbResponse::ApiUserTokensRevoked {
                            count: payload.count,
                        }),
                    11 => map
                        .next_value::<__WireCodecDbResponseActivityPagePayload>()
                        .map(|payload| DbResponse::ActivityPage { page: payload.page }),
                    12 => map
                        .next_value::<__WireCodecDbResponseShapeStatsPagePayload>()
                        .map(|payload| DbResponse::ShapeStatsPage { page: payload.page }),
                    13 => map.next_value::<()>().map(|()| DbResponse::ShapeStatsReset),
                    // FW-3 (FK1 §A.15): decode ONLY the flat external form
                    // `{14: <WireFault>}` — the derived inner payload map
                    // shape is rejected as an invalid identifier.
                    14 => map
                        .next_value::<Box<crate::wire::WireFault>>()
                        .map(|fault| DbResponse::Error { fault }),
                    15 => map
                        .next_value::<__WireCodecDbResponseTxOpenedPayload>()
                        .map(|payload| DbResponse::TxOpened {
                            tx_handle: payload.tx_handle,
                            snapshot_version: payload.snapshot_version,
                            isolation: payload.isolation,
                        }),
                    16 => map
                        .next_value::<__WireCodecDbResponseTxBatchPayload>()
                        .map(|payload| DbResponse::TxBatch {
                            response: payload.response,
                        }),
                    17 => map
                        .next_value::<__WireCodecDbResponseTxCommittedPayload>()
                        .map(|payload| DbResponse::TxCommitted {
                            transaction: payload.transaction,
                        }),
                    18 => map
                        .next_value::<__WireCodecDbResponseTxRolledBackPayload>()
                        .map(|payload| DbResponse::TxRolledBack {
                            tx_handle: payload.tx_handle,
                        }),
                    19 => map.next_value::<ReplResponse>().map(DbResponse::Repl),
                    20 => map
                        .next_value::<__WireCodecDbResponseChangePasswordChallengePayload>()
                        .map(|payload| DbResponse::ChangePasswordChallenge {
                            server_nonce_cp: payload.server_nonce_cp.into_vec(),
                            salt: payload.salt.into_vec(),
                            kdf_memory_kb: payload.kdf_memory_kb,
                            kdf_time: payload.kdf_time,
                            kdf_parallelism: payload.kdf_parallelism,
                            kdf_argon2_version: payload.kdf_argon2_version,
                        }),
                    21 => map
                        .next_value::<()>()
                        .map(|()| DbResponse::ChangePasswordOk),
                    22 => map
                        .next_value::<__WireCodecDbResponseCursorPagePayload>()
                        .map(|payload| DbResponse::CursorPage {
                            cursor_id: payload.cursor_id,
                            page: payload.page,
                            has_more: payload.has_more,
                        }),
                    23 => map
                        .next_value::<__WireCodecDbResponseCursorClosedPayload>()
                        .map(|payload| DbResponse::CursorClosed {
                            cursor_id: payload.cursor_id,
                        }),
                    24 => map
                        .next_value::<__WireCodecDbResponseDdlOpStatusPayload>()
                        .map(|payload| DbResponse::DdlOpStatus {
                            status: payload.status,
                        }),
                    25 => map
                        .next_value::<__WireCodecDbResponseCancelOutcomePayload>()
                        .map(|payload| DbResponse::CancelOutcome {
                            outcome: payload.outcome,
                        }),
                    26 => map
                        .next_value::<__WireCodecDbResponseStatusPayload>()
                        .map(|payload| DbResponse::Status {
                            status: payload.status,
                        }),
                    27 => map
                        .next_value::<__WireCodecDbResponseRecordPayload>()
                        .map(|payload| DbResponse::Record {
                            record: payload.record,
                        }),
                    _ => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }?;
                if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_MULTIPLE_ENTRIES,
                    ));
                }
                Ok(value)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                _: A,
            ) -> Result<Self::Value, A::Error> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_f32<E: serde::de::Error>(self, _: f32) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_char<E: serde::de::Error>(self, _: char) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                _: &'de str,
            ) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_borrowed_bytes<E: serde::de::Error>(
                self,
                _: &'de [u8],
            ) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
        }
        serde::Deserializer::deserialize_any(deserializer, V)
    }
}

/// Decode one named-form variant payload (the entries that follow the
/// `kind` tag, re-encoded to MessagePack by the named codec) back into a
/// [`DbResponse`], using the same derived payload structs as the numeric
/// path. Used only by the sibling named-mode module; unit and newtype
/// variants are handled there.
pub(super) fn decode_payload(kind: &str, bytes: &[u8]) -> Result<DbResponse, String> {
    fn payload<P: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<P, String> {
        rmp_serde::from_slice(bytes).map_err(|_| "named payload decode failed".to_owned())
    }
    match kind {
        "visibility_observed" => {
            let p: __WireCodecDbResponseVisibilityObservedPayload = payload(bytes)?;
            Ok(DbResponse::VisibilityObserved {
                version: p.version,
                visibility: p.visibility,
            })
        }
        "as_of_visibility_timeout" => {
            let p: __WireCodecDbResponseAsOfVisibilityTimeoutPayload = payload(bytes)?;
            Ok(DbResponse::AsOfVisibilityTimeout {
                fault: p.fault,
                requested: p.requested,
                visible_through: p.visible_through,
                blocking_version: p.blocking_version,
            })
        }
        "batch" => {
            let p: __WireCodecDbResponseBatchPayload = payload(bytes)?;
            Ok(DbResponse::Batch {
                response: p.response,
            })
        }
        "user_created" => {
            let p: __WireCodecDbResponseUserCreatedPayload = payload(bytes)?;
            Ok(DbResponse::UserCreated {
                name: p.name,
                user_id: p.user_id.into_vec(),
            })
        }
        "superuser_set" => {
            let p: __WireCodecDbResponseSuperuserSetPayload = payload(bytes)?;
            Ok(DbResponse::SuperuserSet {
                user: p.user,
                on: p.on,
            })
        }
        "replicator_set" => {
            let p: __WireCodecDbResponseReplicatorSetPayload = payload(bytes)?;
            Ok(DbResponse::ReplicatorSet {
                user: p.user,
                on: p.on,
            })
        }
        "api_tokens_listed" => {
            let p: __WireCodecDbResponseApiTokensListedPayload = payload(bytes)?;
            Ok(DbResponse::ApiTokensListed { tokens: p.tokens })
        }
        "api_user_tokens_revoked" => {
            let p: __WireCodecDbResponseApiUserTokensRevokedPayload = payload(bytes)?;
            Ok(DbResponse::ApiUserTokensRevoked { count: p.count })
        }
        "activity_page" => {
            let p: __WireCodecDbResponseActivityPagePayload = payload(bytes)?;
            Ok(DbResponse::ActivityPage { page: p.page })
        }
        "shape_stats_page" => {
            let p: __WireCodecDbResponseShapeStatsPagePayload = payload(bytes)?;
            Ok(DbResponse::ShapeStatsPage { page: p.page })
        }
        "tx_opened" => {
            let p: __WireCodecDbResponseTxOpenedPayload = payload(bytes)?;
            Ok(DbResponse::TxOpened {
                tx_handle: p.tx_handle,
                snapshot_version: p.snapshot_version,
                isolation: p.isolation,
            })
        }
        "tx_batch" => {
            let p: __WireCodecDbResponseTxBatchPayload = payload(bytes)?;
            Ok(DbResponse::TxBatch {
                response: p.response,
            })
        }
        "tx_committed" => {
            let p: __WireCodecDbResponseTxCommittedPayload = payload(bytes)?;
            Ok(DbResponse::TxCommitted {
                transaction: p.transaction,
            })
        }
        "tx_rolled_back" => {
            let p: __WireCodecDbResponseTxRolledBackPayload = payload(bytes)?;
            Ok(DbResponse::TxRolledBack {
                tx_handle: p.tx_handle,
            })
        }
        "change_password_challenge" => {
            let p: __WireCodecDbResponseChangePasswordChallengePayload = payload(bytes)?;
            Ok(DbResponse::ChangePasswordChallenge {
                server_nonce_cp: p.server_nonce_cp.into_vec(),
                salt: p.salt.into_vec(),
                kdf_memory_kb: p.kdf_memory_kb,
                kdf_time: p.kdf_time,
                kdf_parallelism: p.kdf_parallelism,
                kdf_argon2_version: p.kdf_argon2_version,
            })
        }
        "cursor_page" => {
            let p: __WireCodecDbResponseCursorPagePayload = payload(bytes)?;
            Ok(DbResponse::CursorPage {
                cursor_id: p.cursor_id,
                page: p.page,
                has_more: p.has_more,
            })
        }
        "cursor_closed" => {
            let p: __WireCodecDbResponseCursorClosedPayload = payload(bytes)?;
            Ok(DbResponse::CursorClosed {
                cursor_id: p.cursor_id,
            })
        }
        "ddl_op_status" => {
            let p: __WireCodecDbResponseDdlOpStatusPayload = payload(bytes)?;
            Ok(DbResponse::DdlOpStatus { status: p.status })
        }
        "cancel_outcome" => {
            let p: __WireCodecDbResponseCancelOutcomePayload = payload(bytes)?;
            Ok(DbResponse::CancelOutcome { outcome: p.outcome })
        }
        "status" => {
            let p: __WireCodecDbResponseStatusPayload = payload(bytes)?;
            Ok(DbResponse::Status { status: p.status })
        }
        "record" => {
            let p: __WireCodecDbResponseRecordPayload = payload(bytes)?;
            Ok(DbResponse::Record { record: p.record })
        }
        // Fixed diagnostic: the kind tag is untrusted input and is never
        // echoed back.
        _ => Err("unknown named kind".to_owned()),
    }
}

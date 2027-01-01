//! Payload structs of the struct variants of [`super::DbResponse`], used by
//! the hand-written codec.

use super::{
    ActivityPage, BatchResponse, CancelOutcome, CursorId, OperatorStatus, QueryRecord, QueryResult,
    ShapeStatsPage, TransactionInfo, VisibilityState,
};

use crate::auth::auth_key::AuthKeyView;

#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseVisibilityObservedRef<'__wire_codec> {
    pub(super) version: &'__wire_codec u64,
    pub(super) visibility: &'__wire_codec VisibilityState,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseVisibilityObservedPayload {
    pub(super) version: u64,
    pub(super) visibility: VisibilityState,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseAsOfVisibilityTimeoutRef<'__wire_codec> {
    pub(super) fault: &'__wire_codec crate::wire::WireFault,
    pub(super) requested: &'__wire_codec u64,
    pub(super) visible_through: &'__wire_codec u64,
    pub(super) blocking_version: &'__wire_codec u64,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseAsOfVisibilityTimeoutPayload {
    pub(super) fault: Box<crate::wire::WireFault>,
    pub(super) requested: u64,
    pub(super) visible_through: u64,
    pub(super) blocking_version: u64,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseBatchRef<'__wire_codec> {
    pub(super) response: &'__wire_codec BatchResponse,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseBatchPayload {
    pub(super) response: BatchResponse,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseUserCreatedRef<'__wire_codec> {
    pub(super) name: &'__wire_codec String,
    pub(super) user_id: &'__wire_codec serde_bytes::Bytes,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseUserCreatedPayload {
    pub(super) name: String,
    pub(super) user_id: serde_bytes::ByteBuf,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseSuperuserSetRef<'__wire_codec> {
    pub(super) user: &'__wire_codec String,
    pub(super) on: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseSuperuserSetPayload {
    pub(super) user: String,
    pub(super) on: bool,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseReplicatorSetRef<'__wire_codec> {
    pub(super) user: &'__wire_codec String,
    pub(super) on: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseReplicatorSetPayload {
    pub(super) user: String,
    pub(super) on: bool,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseActivityPageRef<'__wire_codec> {
    pub(super) page: &'__wire_codec ActivityPage,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseActivityPagePayload {
    pub(super) page: ActivityPage,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseShapeStatsPageRef<'__wire_codec> {
    pub(super) page: &'__wire_codec ShapeStatsPage,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseShapeStatsPagePayload {
    pub(super) page: ShapeStatsPage,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseTxOpenedRef<'__wire_codec> {
    pub(super) tx_handle: &'__wire_codec u64,
    pub(super) snapshot_version: &'__wire_codec u64,
    pub(super) isolation: &'__wire_codec String,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseTxOpenedPayload {
    pub(super) tx_handle: u64,
    pub(super) snapshot_version: u64,
    pub(super) isolation: String,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseTxBatchRef<'__wire_codec> {
    pub(super) response: &'__wire_codec BatchResponse,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseTxBatchPayload {
    pub(super) response: BatchResponse,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseTxCommittedRef<'__wire_codec> {
    pub(super) transaction: &'__wire_codec TransactionInfo,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseTxCommittedPayload {
    pub(super) transaction: TransactionInfo,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseTxRolledBackRef<'__wire_codec> {
    pub(super) tx_handle: &'__wire_codec u64,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseTxRolledBackPayload {
    pub(super) tx_handle: u64,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseChangePasswordChallengeRef<'__wire_codec> {
    pub(super) server_nonce_cp: &'__wire_codec serde_bytes::Bytes,
    pub(super) salt: &'__wire_codec serde_bytes::Bytes,
    pub(super) kdf_memory_kb: &'__wire_codec u32,
    pub(super) kdf_time: &'__wire_codec u32,
    pub(super) kdf_parallelism: &'__wire_codec u32,
    pub(super) kdf_argon2_version: &'__wire_codec u8,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseChangePasswordChallengePayload {
    pub(super) server_nonce_cp: serde_bytes::ByteBuf,
    pub(super) salt: serde_bytes::ByteBuf,
    pub(super) kdf_memory_kb: u32,
    pub(super) kdf_time: u32,
    pub(super) kdf_parallelism: u32,
    pub(super) kdf_argon2_version: u8,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseCursorPageRef<'__wire_codec> {
    pub(super) cursor_id: &'__wire_codec CursorId,
    pub(super) page: &'__wire_codec QueryResult,
    pub(super) has_more: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseCursorPagePayload {
    pub(super) cursor_id: CursorId,
    pub(super) page: Box<QueryResult>,
    pub(super) has_more: bool,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseCursorClosedRef<'__wire_codec> {
    pub(super) cursor_id: &'__wire_codec CursorId,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseCursorClosedPayload {
    pub(super) cursor_id: CursorId,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseDdlOpStatusRef<'__wire_codec> {
    pub(super) status: &'__wire_codec Option<crate::read::DdlOpStatus>,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseDdlOpStatusPayload {
    pub(super) status: Option<crate::read::DdlOpStatus>,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseCancelOutcomeRef<'__wire_codec> {
    pub(super) outcome: &'__wire_codec CancelOutcome,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseCancelOutcomePayload {
    pub(super) outcome: CancelOutcome,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseStatusRef<'__wire_codec> {
    pub(super) status: &'__wire_codec OperatorStatus,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseStatusPayload {
    pub(super) status: OperatorStatus,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseRecordRef<'__wire_codec> {
    pub(super) record: &'__wire_codec QueryRecord,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseRecordPayload {
    pub(super) record: QueryRecord,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseAuthKeysListedRef<'__wire_codec> {
    pub(super) keys: &'__wire_codec Vec<AuthKeyView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) user: &'__wire_codec Option<String>,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseAuthKeysListedPayload {
    pub(super) keys: Vec<AuthKeyView>,
    #[serde(default)]
    pub(super) user: Option<String>,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseAuthKeyEnrollmentChallengeRef<'__wire_codec> {
    pub(super) challenge_id: &'__wire_codec String,
    pub(super) nonce: &'__wire_codec serde_bytes::Bytes,
    pub(super) expires_at_ns: &'__wire_codec u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) user: &'__wire_codec Option<String>,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseAuthKeyEnrollmentChallengePayload {
    pub(super) challenge_id: String,
    pub(super) nonce: serde_bytes::ByteBuf,
    pub(super) expires_at_ns: u64,
    #[serde(default)]
    pub(super) user: Option<String>,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseAuthKeyAddedRef<'__wire_codec> {
    pub(super) key: &'__wire_codec AuthKeyView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) user: &'__wire_codec Option<String>,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseAuthKeyAddedPayload {
    pub(super) key: AuthKeyView,
    #[serde(default)]
    pub(super) user: Option<String>,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseAuthKeyRevokedRef<'__wire_codec> {
    pub(super) kid: &'__wire_codec String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) user: &'__wire_codec Option<String>,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseAuthKeyRevokedPayload {
    pub(super) kid: String,
    #[serde(default)]
    pub(super) user: Option<String>,
}

#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseSessionsEndedRef<'__wire_codec> {
    pub(super) count: &'__wire_codec u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) user: &'__wire_codec Option<String>,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseSessionsEndedPayload {
    pub(super) count: u32,
    #[serde(default)]
    pub(super) user: Option<String>,
}

#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseRestSessionOpenedRef<'__wire_codec> {
    pub(super) handle: &'__wire_codec serde_bytes::Bytes,
    pub(super) generation: &'__wire_codec u64,
    pub(super) generation_nonce: &'__wire_codec serde_bytes::Bytes,
    pub(super) certificate_sha256: &'__wire_codec serde_bytes::Bytes,
    pub(super) expires_at_ns: &'__wire_codec u64,
    pub(super) query_version_min: &'__wire_codec Option<u8>,
    pub(super) query_version_max: &'__wire_codec Option<u8>,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseRestSessionOpenedPayload {
    pub(super) handle: serde_bytes::ByteBuf,
    pub(super) generation: u64,
    pub(super) generation_nonce: serde_bytes::ByteBuf,
    pub(super) certificate_sha256: serde_bytes::ByteBuf,
    pub(super) expires_at_ns: u64,
    pub(super) query_version_min: Option<u8>,
    pub(super) query_version_max: Option<u8>,
}
#[derive(serde::Serialize)]
pub(super) struct __WireCodecDbResponseRestNoncesIssuedRef<'__wire_codec> {
    pub(super) nonces: &'__wire_codec serde_bytes::Bytes,
    pub(super) ttl_ms: &'__wire_codec u32,
}
#[derive(serde::Deserialize)]
pub(super) struct __WireCodecDbResponseRestNoncesIssuedPayload {
    pub(super) nonces: serde_bytes::ByteBuf,
    pub(super) ttl_ms: u32,
}

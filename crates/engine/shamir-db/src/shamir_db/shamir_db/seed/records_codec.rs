use shamir_engine::meta::MetaEnvelope;
use shamir_types::types::value::QueryValue;

use crate::{DbError, DbResult};

/// `QueryValue`/`Value` decode through `deserialize_any`, which no
/// non-self-describing envelope codec can serve, so the `SDP1` envelope (whose
/// own payload codec is Postcard) carries MessagePack bytes here. Only the
/// envelope wrapping changed with #2208; the payload stays MessagePack.
pub(super) fn encode_schema_records(records: &[QueryValue]) -> DbResult<Vec<u8>> {
    let payload = rmp_serde::to_vec_named(records).map_err(|e| DbError::Codec(e.to_string()))?;
    MetaEnvelope::new(payload)
        .encode()
        .map_err(|e| DbError::Codec(e.to_string()))
}

pub(super) fn decode_schema_records(bytes: &[u8]) -> DbResult<Vec<QueryValue>> {
    // The MessagePack bytes are the WHOLE envelope payload, so the exact door:
    // a byte after them is a typed refusal, not an ignored suffix.
    let payload: Vec<u8> =
        MetaEnvelope::open_exact(bytes).map_err(|e| DbError::Codec(e.to_string()))?;
    rmp_serde::from_slice(&payload).map_err(|e| DbError::Codec(e.to_string()))
}

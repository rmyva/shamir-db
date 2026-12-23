use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::{DbRequest, NESTING_LIMIT_MARKER};

/// Why a request body was refused before dispatch: the refusal label and a
/// server-owned message.
pub(in crate::engine::db_handler) struct RefusedBody {
    pub(in crate::engine::db_handler) label: &'static str,
    pub(in crate::engine::db_handler) message: String,
}

impl RefusedBody {
    fn too_deep(limit: u64) -> Self {
        Self {
            label: "nesting_too_deep",
            message: format!("request nesting exceeds the {NESTING_LIMIT_MARKER}{limit}"),
        }
    }
}

/// Database request bodies are gated at `MAX_RAW_WIRE_DEPTH` before numeric
/// validation or decoding.
pub(in crate::engine::db_handler) fn decode_request_gated(
    req: &[u8],
) -> Result<DbRequest, RefusedBody> {
    if shamir_connect::common::msgpack_extent::depth_exceeds(
        req,
        shamir_connect::common::msgpack_extent::DEFAULT_MAX_INPUT,
        MAX_RAW_WIRE_DEPTH,
    ) {
        return Err(RefusedBody::too_deep(MAX_RAW_WIRE_DEPTH as u64));
    }
    decode_db_request(req).map_err(|e| match e.nesting_limit() {
        Some(limit) => RefusedBody::too_deep(limit),
        None => RefusedBody {
            label: "invalid_request",
            message: e.to_string(),
        },
    })
}

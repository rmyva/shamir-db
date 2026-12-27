use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::preflight::{
    decode_db_request, peek_query_version, RequestDecodeError,
};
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
    decode_db_request(req).map_err(|e| {
        if let Some(limit) = e.nesting_limit() {
            return RefusedBody::too_deep(limit);
        }
        if matches!(e, RequestDecodeError::TooManyValues) {
            return RefusedBody {
                label: "limits",
                message: e.to_string(),
            };
        }
        // A newer language may have a shape this build cannot decode: the
        // version is what to name then.
        match peek_query_version(req).map(crate::version::check_query_lang) {
            Some(Err(unsupported)) => RefusedBody {
                label: "unsupported_query_version",
                message: unsupported.to_string(),
            },
            _ => RefusedBody {
                label: "invalid_request",
                message: e.to_string(),
            },
        }
    })
}

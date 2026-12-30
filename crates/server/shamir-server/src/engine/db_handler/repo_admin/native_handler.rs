use shamir_connect::server::session::Session;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::preflight::{
    decode_db_request, peek_query_version, RequestDecodeError,
};
use shamir_query_types::wire::{DbRequest, DbResponse, NESTING_LIMIT_MARKER};

use super::admin::{check_destructive_hmacs, refused_admin_op};
use super::cursor_handlers::error_response;
use super::handler::{session_actor, ShamirDbHandler};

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

impl ShamirDbHandler {
    /// The refusal a batch gets before any of its operations runs, as far as
    /// that does not depend on field ids. A listener that registers field names
    /// for its caller asks first, so that a refused request registers none.
    pub(in crate::engine) async fn refused_before_names(
        &self,
        session: &Session,
        request: &DbRequest,
    ) -> Option<DbResponse> {
        let (DbRequest::Execute {
            query_version,
            db,
            batch,
        }
        | DbRequest::TxExecute {
            query_version,
            db,
            batch,
            ..
        }) = request
        else {
            return None;
        };
        let refuse =
            |code: &str, message: String| crate::db_handler::db_error_response(code, message);
        if let Err(unsupported) = crate::version::check_query_lang(*query_version) {
            return Some(refuse("unsupported_query_version", unsupported.to_string()));
        }
        if let Some(slot) = refused_admin_op(&self.db, session, batch).await {
            let message = format!("query '{slot}' requires superuser (admin/auth op)");
            return Some(refuse("permission_denied", message));
        }
        if let Err((slot, code, message)) = check_destructive_hmacs(session, db, batch) {
            return Some(refuse(code, format!("query '{slot}': {message}")));
        }
        let rights = self
            .db
            .check_batch_rights(batch, session_actor(session), db)
            .await;
        rights.err().map(|error| error_response(&error))
    }
}

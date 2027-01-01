use shamir_query_types::wire::DbResponse;

use crate::error::{detailed_fault, render_fault};
use crate::{ClientError, LostOutcome};

/// Map only actual wire fields; generic Error carries no structured positions.
///
/// FK1 §15: failures travel as typed numeric [`WireFault`] maps; the SDK
/// renders the stable code string and structured positions locally. The
/// visibility-family codes keep their historical classification (the
/// dedicated `DbResponse` variants identify them; the fault code namespace
/// is unchanged).
pub(crate) fn map_response(response: DbResponse) -> Result<DbResponse, ClientError> {
    match response {
        DbResponse::AsOfVisibilityTimeout {
            fault,
            requested,
            visible_through,
            blocking_version,
        } => {
            let (code, message) = render_fault(&fault);
            Err(ClientError::AsOfVisibilityTimeout {
                code,
                message,
                requested,
                visible_through,
                blocking_version,
                outcome: LostOutcome::NothingApplied,
            })
        }
        DbResponse::Error { fault } => {
            let refusal = LostOutcome::of_code(Some(fault.code));
            let (code, message) = render_fault(&fault);
            Err(ClientError::Db {
                code,
                message,
                fault: detailed_fault(fault),
                // `ClientError::of_request` knows what was sent.
                outcome: refusal,
            })
        }
        // The two P1/P2 success kinds are accepted BY NAME (not through the
        // catch-all below) and returned unchanged.
        DbResponse::Status { .. } | DbResponse::Record { .. } => Ok(response),
        other => Ok(other),
    }
}

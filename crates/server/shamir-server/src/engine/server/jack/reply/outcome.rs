//! Whether a request took effect, in the words of the named replies.

use serde::Serialize;
use shamir_query_types::batch::{TransactionInfo, TransactionStatus};
use shamir_query_types::wire::preflight::decode_db_response;
use shamir_query_types::wire::DbResponse;

/// `outcome` of a refusal: whether repeating a write could do it twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::engine::server::jack) enum Outcome {
    NotApplied,
    Applied,
    Unknown,
}

/// The outcome of a request whose numeric reply is there but cannot be shown.
pub(in crate::engine::server::jack) fn outcome_of_reply(numeric: &[u8]) -> Outcome {
    match decode_db_response(numeric) {
        Ok(DbResponse::Batch { response }) => {
            let transaction = response.transaction.as_ref();
            transaction.map_or(Outcome::Applied, outcome_of_commit)
        }
        Ok(DbResponse::TxCommitted { transaction }) => outcome_of_commit(&transaction),
        // One error answers all operations of a batch, those before it included.
        Ok(DbResponse::Error { .. }) | Err(_) => Outcome::Unknown,
        Ok(_) => Outcome::Applied,
    }
}

fn outcome_of_commit(transaction: &TransactionInfo) -> Outcome {
    match transaction.status {
        TransactionStatus::Committed => Outcome::Applied,
        TransactionStatus::Aborted => Outcome::NotApplied,
        TransactionStatus::Indeterminate => Outcome::Unknown,
    }
}

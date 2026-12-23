//! Wire-level application DTOs that ride inside the post-handshake
//! `RequestEnvelope.req` / `ResponseEnvelope.res` payload — i.e. the
//! "what does the client say to the database?" layer, distinct from
//! the SCRAM handshake (in `shamir-connect`) and the in-batch query
//! ops (in `crate::batch`).
//!
//! Lives here so that both the server (`shamir-server::db_handler`)
//! and the client SDK (`shamir-client`) reference the same definitions
//! without one depending on the other.

pub mod codec;
pub mod db_message;
pub mod preflight;
pub mod replicated;
pub mod scalars;

pub use crate::auth::auth_key;
pub use crate::auth::auth_key::{AuthKeyAlgorithm, AuthKeyView};

#[cfg(test)]
mod tests;

pub use db_message::{
    error_code, DbRequest, DbResponse, OperatorStatus, SessionsEnded, StatusReplication,
    StatusRepository, StatusRole, StatusStampOutcome, StatusWal, CURRENT_QUERY_LANG_VERSION,
};
pub use repl::{ReplRepoInfo, ReplRequest, ReplResponse, ReplTableInfo};
pub use replicated::repl;
pub use scalars::change_password_secrets;
pub use scalars::change_password_secrets::{ActiveKeysChoice, ChangePasswordSecrets};
pub use scalars::cursor_id;
pub use scalars::cursor_id::CursorId;
pub use scalars::record_id_string;
pub use scalars::wire_fault::{nesting_limit_in, WireFault, WireFaultCode, NESTING_LIMIT_MARKER};

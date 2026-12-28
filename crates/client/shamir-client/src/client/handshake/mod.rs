mod auth_ok;
mod key_login;
mod password_change;
mod scram;
#[cfg(test)]
mod tests;
pub(in crate::client) mod wire;

pub use key_login::{CredentialKey, CredentialSigner, SignFuture, SignerError};

pub(crate) use wire::negotiate_query_version;

pub(crate) use key_login::{run_key_login, KeyLoginOutcome, KeyLoginRequest};

pub(crate) use scram::{run_scram, ScramOutcome, ScramRequest};

pub(in crate::client) use key_login::{fresh_client_nonce, PHASE_KEY_LOGIN};

pub(in crate::client) use scram::{PHASE_KDF, PHASE_SCRAM};

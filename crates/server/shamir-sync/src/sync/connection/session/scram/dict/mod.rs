//! Provider trait so shamir-sync can request authorization-time dictionary
//! snapshots without depending on shamir-server (delivery §5, lane 2b).

mod provider;

pub(crate) use provider::auth_ok_dictionaries;
#[cfg(test)]
pub(crate) use provider::auth_ok_dictionaries_for;
pub use provider::DictionaryProvider;

//! Offline Jack answer public-key command.

use std::path::{Path, PathBuf};

use shamir_sync::format_stamp::{inspect_gate, EpochPolicy, StampError};

use crate::server_meta::{open_existing, MetaError};

/// Public-only output of `jack-public-key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JackPublicKeyReport {
    /// Raw Ed25519 public key.
    pub public_key: [u8; 32],
    /// Stable Jack key identifier.
    pub key_id: String,
}

/// Why the offline public-key command could not complete.
#[derive(Debug, thiserror::Error)]
pub enum JackPublicKeyError {
    /// The directory has no initialized server metadata.
    #[error("no server data in {0}")]
    NoServerData(PathBuf),
    /// A live server appears to hold the data-dir maintenance lock.
    #[error("server appears to be running against data dir {0}")]
    Locked(PathBuf),
    /// Unexpected maintenance-lock acquisition failure.
    #[error("maintenance lock: {0}")]
    Lock(#[from] std::io::Error),
    /// This binary must not write the data directory's format.
    #[error("data directory format: {0}")]
    Format(#[from] StampError),
    /// The server metadata could not be read or written.
    #[error("server metadata: {0}")]
    Meta(#[from] MetaError),
}

/// Read or create the separately persisted answer key and return public data.
pub fn run(data_dir: &Path) -> Result<JackPublicKeyReport, JackPublicKeyError> {
    let meta_path = data_dir.join("server_meta");
    if !meta_path.is_dir() {
        return Err(JackPublicKeyError::NoServerData(data_dir.to_path_buf()));
    }
    let _lock = shamir_sync::durability::maintenance_lock::acquire_with(data_dir, |_| {
        JackPublicKeyError::Locked(data_dir.to_path_buf())
    })?;
    inspect_gate(data_dir, &EpochPolicy::compiled())?;
    let meta = open_existing(data_dir.join("server_meta"))?;
    let keypair = meta.jack_answer_key()?;
    let public_key = keypair.public_bytes();
    let key_id = shamir_server_security::jack_key_id(&public_key);
    Ok(JackPublicKeyReport { public_key, key_id })
}

#[cfg(test)]
#[path = "tests/jack_public_key_tests.rs"]
mod tests;

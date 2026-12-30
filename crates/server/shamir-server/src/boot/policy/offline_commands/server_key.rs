//! Replacement of a stolen server identity key (`replace-server-key`).
//!
//! Runs with the server stopped, under the data-dir maintenance lock. Unlike a
//! planned rotation it keeps no previous key, opens no overlap and signs no
//! rotation proof: nothing made with the old key is accepted for the new one.
//! Sessions live in memory and have ended with the stop. The action is audited
//! in the server's audit log (`replace_server_key`).

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use shamir_connect::common::crypto::sha256;
use shamir_connect::common::time::UnixNanos;
use shamir_sync::format_stamp::{inspect_gate, EpochPolicy, StampError};

use crate::offline_access::{AuditRecordError, OfflineAudit};
use crate::server_meta::{open_existing, MetaError};

/// Arguments of one key replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceServerKeyArgs {
    /// Audit actor recorded with the replacement.
    pub actor: String,
}

/// Outcome of one key replacement. Holds public values only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceServerKeyReport {
    /// `SHA256` of the replaced public key.
    pub previous_pin: [u8; 32],
    /// `SHA256` of the new public key.
    pub pin: [u8; 32],
    /// Replaced Jack answer public key, when one had already been created.
    pub jack_public_key: Option<[u8; 32]>,
    /// Version of the new key.
    pub key_version: u64,
    /// The key is replaced, but the closing audit entry failed.
    pub unrecorded: Option<String>,
}

/// What the operator reads after the replacement.
impl fmt::Display for ReplaceServerKeyReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "server key replaced, version {}", self.key_version)?;
        writeln!(f, "old pin: {}", hex::encode(self.previous_pin))?;
        writeln!(f, "new pin: {}", hex::encode(self.pin))?;
        if let Some(public_key) = self.jack_public_key {
            writeln!(f, "new jack answer public key: {}", hex::encode(public_key))?;
            writeln!(
                f,
                "new jack answer public key (base64url): {}",
                super::jack_public_key::base64url(&public_key)
            )?;
            writeln!(
                f,
                "jack answer key id: {}",
                shamir_server_security::jack_key_id(&public_key)
            )?;
        }
        f.write_str(
            "\
also replaced: server_secret, lockout_secret (failed-login counters and
lockouts of accounts start again) and the ticket key. All sessions have ended.

do next:
1. Start the server. It refuses nothing by itself: clients refuse it until
   they have the new pin.
2. Hand the new pin over a separate channel and set it in the trusted pin of
   every client (Rust, TypeScript, Node), in `pin` of every shell profile and
   in [replication].upstream_pins of every follower, then restart the
   follower. A follower without a configured pin trusts the first key it
   sees after its restart.
3. NOT replaced: audit_chain_key, the retained audit log verifies only with
   it. Whoever has the copy can rewrite that log so it still verifies: copy
   the audit log to another host now and check it against what you know.
4. Backups made before this hold the old key. A restore brings it back: run
   this command again after any restore, and protect or delete old backups.
5. If more than server_meta was taken, replace the TLS key too, treat the
   passwords as exposed and see `recover-superuser`.",
        )
    }
}

/// Why nothing was replaced.
#[derive(Debug, thiserror::Error)]
pub enum ReplaceKeyError {
    /// A live server appears to hold the data-dir maintenance lock.
    #[error("server appears to be running against data dir {0}")]
    Locked(PathBuf),
    /// Unexpected maintenance-lock acquisition failure.
    #[error("maintenance lock: {0}")]
    Lock(#[from] std::io::Error),
    /// The system clock could not produce a timestamp.
    #[error("system clock unavailable")]
    Clock,
    /// `--actor` was empty.
    #[error("empty actor")]
    EmptyArgument,
    /// The directory holds no server metadata.
    #[error("no server data in {0}")]
    NoServerData(PathBuf),
    /// The operator did not confirm.
    #[error("not confirmed; nothing was changed")]
    Declined,
    /// This binary must not write the data directory's format.
    #[error("data directory format: {0}")]
    Format(#[from] StampError),
    /// The server metadata could not be read or written.
    #[error("server metadata: {0}")]
    Meta(#[from] MetaError),
    /// The server's audit log did not verify or did not take the entry.
    #[error("server audit log: {0}")]
    Audit(#[from] AuditRecordError),
}

/// Details of the server audit entry.
#[derive(Serialize)]
struct ReplaceDetails<'a> {
    actor: &'a str,
    previous_pin: String,
    /// Absent in the intent entry.
    pin: Option<String>,
}

/// Replace the identity key of the stopped server's data directory. `confirm`
/// is asked once every check has passed and before anything changes.
pub fn run(
    data_dir: &Path,
    args: &ReplaceServerKeyArgs,
    confirm: impl FnOnce() -> bool,
) -> Result<ReplaceServerKeyReport, ReplaceKeyError> {
    if args.actor.is_empty() {
        return Err(ReplaceKeyError::EmptyArgument);
    }
    // Before the lock and the open: both would create files.
    let meta_dir = data_dir.join("server_meta");
    if !meta_dir.is_dir() {
        return Err(ReplaceKeyError::NoServerData(data_dir.to_path_buf()));
    }
    let _lock = shamir_sync::durability::maintenance_lock::acquire_with(data_dir, |_| {
        ReplaceKeyError::Locked(data_dir.to_path_buf())
    })?;
    inspect_gate(data_dir, &EpochPolicy::compiled())?;
    let now_ns = UnixNanos::try_now()
        .map_err(|_| ReplaceKeyError::Clock)?
        .as_u64();
    let meta = open_existing(meta_dir)?;
    let previous_pin = sha256(&meta.identity_state()?.current_pub());
    // A malformed optional answer row must refuse before audit intent or mutation.
    crate::server_meta::validate_jack_answer_for_replace(&meta)?;
    if !confirm() {
        return Err(ReplaceKeyError::Declined);
    }
    // Verified before anything changes: a broken history refuses.
    let audit = OfflineAudit::open(data_dir, meta)?;
    let mut details = ReplaceDetails {
        actor: &args.actor,
        previous_pin: hex::encode(previous_pin),
        pin: None,
    };
    audit.intend("replace_server_key", "", &details, now_ns)?;
    let (key_version, jack_public_key) = audit.meta().replace_stolen_keys(now_ns)?;
    let pin = sha256(&audit.meta().identity_state()?.current_pub());
    details.pin = Some(hex::encode(pin));
    // The key is replaced: a failure here must not hide the new pin.
    let unrecorded = audit
        .append("replace_server_key", "", &details, now_ns)
        .err()
        .map(|error| error.to_string());
    Ok(ReplaceServerKeyReport {
        previous_pin,
        pin,
        jack_public_key,
        key_version,
        unrecorded,
    })
}

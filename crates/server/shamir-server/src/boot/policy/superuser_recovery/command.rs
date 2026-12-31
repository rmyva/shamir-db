//! A new way into one superuser account, for the administrator of the host.
//!
//! Runs with the server stopped, under the data-dir maintenance lock; on Unix
//! with the rights of the data's owner, not root's. The named superuser gets a
//! new one-time bootstrap token as its password; its keys and sessions end and
//! it may set its own password once again. The change is audited in the user
//! directory (`RecoverSuperuser`) and in the server's audit log
//! (`recover_superuser`).

use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Serialize;
use shamir_connect::common::crypto::{sha256, try_random_array};
use shamir_connect::common::error::Error;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::admin::UserDirectory;
use shamir_sync::format_stamp::{inspect_gate, EpochPolicy, StampError};
use zeroize::Zeroizing;

use crate::bootstrap::{
    matching_bootstrap_token_file, password_verifier, remove_matching_bootstrap_token_file,
    BOOTSTRAP_TOKEN_FILE, BOOTSTRAP_TOKEN_TTL_NS,
};
use crate::config::KdfConfig;
use crate::offline_access::{enter, AccessError, AuditRecordError, DataUse, OfflineAudit};
use crate::server_meta::{open_existing, MetaError, ServerMetaStore};
use crate::user_directory::FjallUserDirectory;

/// Arguments of one superuser recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuperuserRecoveryArgs {
    /// Existing superuser that gets the new token.
    pub user: String,
    /// Audit actor recorded with the recovery.
    pub actor: String,
}

/// Outcome of one superuser recovery.
pub struct SuperuserRecoveryReport {
    /// Account that was recovered.
    pub user: String,
    /// The new one-time token: the account's password until its first login.
    pub token: Zeroizing<String>,
    /// How many login keys were revoked.
    pub revoked_keys: usize,
}

impl fmt::Debug for SuperuserRecoveryReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SuperuserRecoveryReport")
            .field("user", &self.user)
            .field("token", &"<REDACTED>")
            .field("revoked_keys", &self.revoked_keys)
            .finish()
    }
}

/// Why nothing was recovered.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    /// The process is neither root nor an elevated Administrator.
    #[error(
        "recover-superuser must run as root (Unix) or as an elevated Administrator (Windows); \
         nothing was changed"
    )]
    NotPrivileged,
    /// A live server appears to hold the data-dir maintenance lock.
    #[error("server appears to be running against data dir {0}")]
    Locked(PathBuf),
    /// Unexpected maintenance-lock acquisition failure.
    #[error("maintenance lock: {0}")]
    Lock(#[from] std::io::Error),
    /// The system clock could not produce a timestamp.
    #[error("system clock unavailable")]
    Clock,
    /// `--user` or `--actor` was empty.
    #[error("empty user or actor")]
    EmptyArgument,
    /// The directory holds no user directory and server metadata.
    #[error("no server data in {0}")]
    NoServerData(PathBuf),
    /// A symlink or reparse point where the command would write through it.
    #[error("{0} is a link; recover-superuser does not work through links")]
    Link(PathBuf),
    /// An entry of the data directory could not be inspected.
    #[error("cannot open {0}: {1}")]
    Access(PathBuf, #[source] std::io::Error),
    /// Unix: no account can safely be chosen to work as.
    #[error("unsafe data ownership: {0}; fix owner and mode, then run again")]
    Ownership(&'static str),
    /// Unix: the identity of the data's owner could not be taken.
    #[error("could not take the identity of the data owner: {0}")]
    Identity(#[source] std::io::Error),
    /// This binary must not write the data directory's format.
    #[error("data directory format: {0}")]
    Format(#[from] StampError),
    /// The user directory did not open.
    #[error("open users directory: {0}")]
    Open(#[from] fjall::Error),
    /// Deriving or storing the new credential failed.
    #[error("superuser credential: {0}")]
    Credential(#[from] Error),
    /// The server's audit log did not verify or did not take the entry.
    #[error("server audit log: {0}")]
    Audit(#[from] AuditRecordError),
    /// The bootstrap-token record could not be read or written.
    #[error("bootstrap token record: {0}")]
    BootstrapToken(#[from] MetaError),
    /// No such account.
    #[error("no user named {0}")]
    UnknownUser(String),
    /// The account exists but does not have the superuser flag.
    #[error("user {0} is not a superuser")]
    NotSuperuser(String),
    /// Non-login-form superuser names are refused before touching data.
    #[error(
        "user {0} is a superuser, but its stored name is not in login form; \
         recover-superuser refuses to rename accounts or issue tokens for unreachable identities"
    )]
    NonLoginFormAdmin(String),
    /// An imported identity that can never log in.
    #[error("user {0} is a disabled imported identity")]
    Disabled(String),
    /// The tracked bootstrap-token file does not match the token record.
    #[error("bootstrap token file does not match its record: {0}")]
    TokenFileMismatch(PathBuf),
    /// The single token record belongs to another account that still needs it.
    #[error(
        "an unused bootstrap token of user {0} is still valid: log in with it, or wait until it \
         expires, then run the command again"
    )]
    TokenOutstanding(String),
}

impl From<AccessError> for RecoveryError {
    fn from(error: AccessError) -> Self {
        match error {
            AccessError::NoServerData(dir) => Self::NoServerData(dir),
            AccessError::Link(path) => Self::Link(path),
            AccessError::Access(path, e) | AccessError::HandOver(path, e) => Self::Access(path, e),
            // Only a restore or an import asks for this.
            AccessError::Writable(path) => Self::Access(path, ErrorKind::PermissionDenied.into()),
            AccessError::Ownership(why) => Self::Ownership(why),
            AccessError::Identity(e) => Self::Identity(e),
        }
    }
}

/// Details of the server audit entry.
#[derive(Serialize)]
struct RecoveryDetails<'a> {
    actor: &'a str,
    /// Absent in the intent entry.
    revoked_keys: Option<usize>,
}

/// Give the superuser `args.user` of the stopped server's data directory a new
/// one-time token. `is_privileged` is asked before anything is touched; the
/// command line passes [`super::process_is_privileged`].
///
/// On Unix a root caller is left running as the data's owner, all threads and
/// for good.
pub fn run(
    data_dir: &Path,
    args: &SuperuserRecoveryArgs,
    kdf: &KdfConfig,
    is_privileged: impl FnOnce() -> bool,
) -> Result<SuperuserRecoveryReport, RecoveryError> {
    if !is_privileged() {
        return Err(RecoveryError::NotPrivileged);
    }
    if args.user.is_empty() || args.actor.is_empty() {
        return Err(RecoveryError::EmptyArgument);
    }
    // Refuse non-login-form admin spellings before entering or locking data.
    if args.user.to_lowercase() != args.user
        || crate::bootstrap::account_name(&args.user)
            .is_ok_and(|normalized| normalized != args.user)
    {
        return Err(RecoveryError::NonLoginFormAdmin(args.user.clone()));
    }
    // Before the lock: nothing is opened or created until this passes.
    let access = enter(DataUse::Existing(data_dir))?;
    let data_dir = access.path().unwrap_or(data_dir);
    let _lock = shamir_sync::durability::maintenance_lock::acquire_with(data_dir, |_| {
        RecoveryError::Locked(data_dir.to_path_buf())
    })?;
    inspect_gate(data_dir, &EpochPolicy::compiled())?;
    let kdf = KdfParams {
        memory_kb: kdf.memory_kb,
        time: kdf.time,
        parallelism: kdf.parallelism,
        argon2_version: kdf.argon2_version,
    };
    reset_access(data_dir, args, &kdf)
}

/// The writes of [`run`].
fn reset_access(
    data_dir: &Path,
    args: &SuperuserRecoveryArgs,
    kdf: &KdfParams,
) -> Result<SuperuserRecoveryReport, RecoveryError> {
    let now_ns = UnixNanos::try_now()
        .map_err(|_| RecoveryError::Clock)?
        .as_u64();
    let directory = FjallUserDirectory::open(data_dir.join("users"))?;
    let unknown = || RecoveryError::UnknownUser(args.user.clone());
    let stored = directory.stored_name(&args.user)?.ok_or_else(unknown)?;
    let user = stored.as_str();
    let state = directory
        .user_id(user)
        .and_then(|id| directory.state_by_user_id(&id))
        .ok_or_else(unknown)?;
    if !is_login_form_name(user) && !state.disabled {
        return Err(RecoveryError::NonLoginFormAdmin(user.to_string()));
    }
    if !state.superuser {
        return Err(RecoveryError::NotSuperuser(user.to_string()));
    }
    if state.disabled {
        return Err(RecoveryError::Disabled(user.to_string()));
    }
    let meta = open_existing(data_dir.join("server_meta"))?;
    // Verified before any record changes: a broken history refuses.
    let audit = OfflineAudit::open(data_dir, meta)?;
    let token_record = audit.meta().read_bootstrap_token_state(now_ns)?;
    let expired = expired_token_owner(&directory, audit.meta(), user, now_ns)?;
    let file_record = if token_record.active
        && (token_record.username.as_deref() == Some(user) || expired.is_some())
    {
        let record = audit.meta().bootstrap_token_file_record()?;
        if let Some((path, recorded_hash)) = record.as_ref() {
            if path != &data_dir.join(BOOTSTRAP_TOKEN_FILE)
                || matching_bootstrap_token_file(path, recorded_hash)? == Some(false)
            {
                return Err(RecoveryError::TokenFileMismatch(path.clone()));
            }
        }
        record
    } else {
        None
    };
    if let Some((path, recorded_hash)) = file_record.as_ref() {
        if matching_bootstrap_token_file(path, recorded_hash)? == Some(false) {
            return Err(RecoveryError::TokenFileMismatch(path.clone()));
        }
    }
    let begun = RecoveryDetails {
        actor: &args.actor,
        revoked_keys: None,
    };
    audit.intend("recover_superuser", user, &begun, now_ns)?;
    if let Some(other) = expired {
        // This account is already unusable because its one-time token expired.
        // A removed owner needs no record rewrite.
        if directory.user_id(&other).is_some() {
            let discarded = new_token()?;
            directory.replace_verifier(&other, &password_verifier(discarded.as_bytes(), kdf)?)?;
        }
    }

    let token = new_token()?;
    let verifier = password_verifier(token.as_bytes(), kdf)?;
    // The account first: a failure before the token is shown leaves a password
    // nobody knows, and the command can be run again.
    let revoked_keys = directory.reset_superuser_access(user, &verifier, &args.actor, now_ns)?;
    audit.append(
        "recover_superuser",
        user,
        &RecoveryDetails {
            actor: &args.actor,
            revoked_keys: Some(revoked_keys),
        },
        now_ns,
    )?;
    let token_file = data_dir.join(BOOTSTRAP_TOKEN_FILE);
    if let Err(error) = audit.meta().set_bootstrap_token(
        user,
        sha256(token.as_bytes()),
        now_ns.saturating_add(BOOTSTRAP_TOKEN_TTL_NS),
        token_file.clone(),
    ) {
        return Err(error.into());
    }
    if let Some((path, recorded_hash)) = file_record {
        if matching_bootstrap_token_file(&path, &recorded_hash)? == Some(true) {
            let _ = remove_matching_bootstrap_token_file(&path, &recorded_hash);
        }
    }
    Ok(SuperuserRecoveryReport {
        user: user.to_string(),
        token,
        revoked_keys,
    })
}

fn is_login_form_name(name: &str) -> bool {
    crate::bootstrap::account_name(name).is_ok_and(|login_name| login_name == name)
}

/// There is one token record. Overwriting the unused token of another account
/// would leave that token as its password for good: refused while it is valid,
/// and once expired that account is returned, to have it ended first.
fn expired_token_owner(
    directory: &FjallUserDirectory,
    meta: &ServerMetaStore,
    user: &str,
    now_ns: u64,
) -> Result<Option<String>, RecoveryError> {
    let token = meta.read_bootstrap_token_state(now_ns)?;
    let Some(other) = token.username.filter(|name| token.active && name != user) else {
        return Ok(None);
    };
    // A missing account is an orphan record, not a valid token owner: a
    // matching tracked file can be retired safely when issuing the new token.
    if directory.user_id(&other).is_none() {
        return Ok(Some(other));
    }
    // A chosen password leaves stale bookkeeping that cannot authenticate.
    if !matches!(directory.password_chosen(&other), Ok(false)) {
        return Ok(None);
    }
    if !token.expired {
        return Err(RecoveryError::TokenOutstanding(other));
    }
    Ok(Some(other))
}

/// 32 random bytes in the bootstrap token's alphabet.
fn new_token() -> Result<Zeroizing<String>, Error> {
    let raw: [u8; 32] = try_random_array().map_err(Error::from)?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(raw)))
}

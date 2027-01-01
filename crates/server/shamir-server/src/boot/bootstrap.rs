//! Bootstrap helper — creates the first `superuser` SCRAM account on a
//! fresh data directory.
//!
//! Once token material has been written, we commit its lifecycle metadata before
//! inserting the account. A failed account flush keeps the file and record: the
//! account may already be durable, and the token is its only usable password.
//! An existing token record or token file is never overwritten.
//!
//! Idempotent: a subsequent boot with the same account is a no-op. A
//! subsequent boot with a *different* password does **not** rotate the
//! existing record — password rotation is a separate flow (the
//! `changePassword` SCRAM ceremony, spec §12.5). Do not delete a user-directory
//! file to force rotation; use the separate password or recovery flow.
//!
//! An existing legacy superuser whose stored name is not in login form is not
//! repaired by bootstrap or recovery and is never renamed. An existing
//! non-superuser account under the requested name is left alone; the warning
//! directs the operator to drop it or choose a new password before promoting
//! it. Disabled imported identity names are listed, but cannot log in or recover.
//!
//! Random-token mode: when the operator passes no password
//! ([`BootstrapPolicy::RandomToken`]), this helper generates a 32-byte
//! URL-safe token, prints it ONCE to the configured logger at WARN level,
//! AND writes it to `data_dir/bootstrap_token.txt` (or the operator's
//! `--bootstrap-token-path` override — see `BootstrapPolicy::RandomToken`)
//! with restrictive permissions. The token is truly one-time (CR-A6): on
//! the FIRST successful login for this username (primary path), or via a
//! 24h TTL boot-time sweep for any token nobody ever used (backstop), the
//! server (`connection/handshake.rs` / `server/server_server_launcher/launch.rs`, both
//! wired via `ServerMetaStore`) removes the token file, consumes the
//! bookkeeping record, AND rotates the account's SCRAM credential
//! (`stored_key`/`server_key`) to a freshly-generated random value that is
//! never logged or persisted anywhere — so the token itself stops
//! authenticating after either event, instead of continuing to work as a
//! permanent password. Operators who want an immediate belt-and-braces
//! guarantee can still delete the file manually right after reading it and
//! logging in — that remains safe and recommended, it's just no longer the
//! only mechanism.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use shamir_connect::common::crypto::{constant_time_eq, sha256, try_random_array};
use shamir_connect::common::error::{Error as ConnectError, Result as ConnectResult};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::user_record::UserRecord;
use shamir_private_dir::create_secret_file;
use zeroize::Zeroizing;

use crate::db_handler::derive_scram_record_in;
use crate::server_meta::{MetaError, ServerMetaStore};
use crate::user_directory::FjallUserDirectory;

/// Default name of the auto-created superuser.
pub const DEFAULT_BOOTSTRAP_NAME: &str = "admin";

/// File name used for the random-token mode (relative to `data_dir`).
pub const BOOTSTRAP_TOKEN_FILE: &str = "bootstrap_token.txt";

/// TTL for an outstanding bootstrap token, matching the existing
/// resumption-ticket TTL convention (`handshake.rs::RESUMPTION_TICKET_TTL_NS`).
/// A token nobody ever used to log in is best-effort-deleted and consumed
/// by the boot-time sweep in `server_launcher/launch.rs` once this TTL elapses.
pub const BOOTSTRAP_TOKEN_TTL_NS: u64 = 24 * shamir_connect::common::time::ns::HOUR;

/// What credentials to use for the bootstrap account.
#[derive(Debug, Clone)]
pub enum BootstrapPolicy<'a> {
    /// Use the supplied password verbatim. Caller is responsible for
    /// cleaning up the buffer.
    Password(&'a [u8]),
    /// Generate a 32-byte random token and use it as the password. The
    /// optional path overrides the default `data_dir/bootstrap_token.txt`
    /// output location (recommended: a tmpfs path so `backup --to` never
    /// captures it).
    RandomToken(Option<PathBuf>),
}

/// Outcome of [`ensure_superuser`].
#[derive(Debug, Clone)]
pub enum BootstrapOutcome {
    /// The directory already contained an entry for `name`; nothing was
    /// touched.
    AlreadyExists,
    /// The directory already contained an entry for `name`, which is no
    /// superuser, and no other account is one either; nothing was touched.
    /// Nobody can administer the server.
    NoSuperuser {
        /// The exact stored name of the colliding account.
        existing_name: String,
        /// Whether that stored name is itself a login-form name.
        login_form: bool,
    },
    /// A disabled imported identity owns the requested name; it cannot be
    /// logged in to or promoted by bootstrap.
    DisabledNameExists {
        /// The exact imported name.
        existing_name: String,
    },
    /// There is no `name`, but the directory already has these superusers;
    /// nothing was touched. The bootstrap path only creates the first one.
    SuperuserExists {
        /// The sorted, unique names shown to the operator, including disabled imports.
        names: Vec<String>,
        /// Imported disabled identity names included in the warning.
        disabled_names: Vec<String>,
        /// Superusers whose stored names are not names a login can use.
        non_login_names: Vec<String>,
    },
    /// A new entry was created. For [`BootstrapPolicy::RandomToken`] mode
    /// the token was also written to disk; the path is returned.
    Created {
        /// `Some(token)` only for `RandomToken` mode; `None` if the
        /// caller supplied a password.
        token: Option<String>,
        /// Path to the token file (when present), for the operator to
        /// `cat` / `tail` and then delete.
        token_path: Option<std::path::PathBuf>,
    },
}

/// Errors specific to the bootstrap helper.
#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    /// Argon2id derivation, redb commit, or other shamir-connect failure.
    #[error("bootstrap: {0}")]
    Connect(#[from] ConnectError),
    /// File-system error writing the token file.
    #[error("bootstrap io: {0}")]
    Io(#[from] std::io::Error),
    /// The single unused bootstrap token of another account is still valid.
    #[error(
        "an unused bootstrap token of user {0} is still valid; bootstrap did not replace its \
         record or token file"
    )]
    TokenOutstanding(String),
    /// Server metadata could not record the token lifecycle.
    #[error("bootstrap token record: {0}")]
    Meta(#[from] MetaError),
}

/// The form of `name` a login looks for; the account is stored under it.
pub fn account_name(name: &str) -> ConnectResult<String> {
    Ok(NormalizedUsername::from_raw(name)?.as_str().to_owned())
}

/// Make sure `dir` has a first superuser, stored under the [`account_name`] of
/// `name`. See module docs for semantics.
///
/// `data_dir` is only used in `RandomToken` mode (to place the token
/// file). The `kdf` params control the Argon2id cost — pass the same
/// defaults the production handshake will use so a token-mode account
/// can log in straight away.
pub fn ensure_superuser(
    dir: &FjallUserDirectory,
    data_dir: &Path,
    name: &str,
    policy: BootstrapPolicy<'_>,
    kdf: &KdfParams,
) -> Result<BootstrapOutcome, BootstrapError> {
    ensure_superuser_inner(dir, data_dir, name, policy, kdf, None)
}

/// Like [`ensure_superuser`], but commits the random-token lifecycle record
/// after its secret file and before the account can become durable.
pub(crate) fn ensure_superuser_with_token_record(
    dir: &FjallUserDirectory,
    data_dir: &Path,
    name: &str,
    policy: BootstrapPolicy<'_>,
    kdf: &KdfParams,
    meta: &ServerMetaStore,
    now_ns: u64,
) -> Result<BootstrapOutcome, BootstrapError> {
    ensure_superuser_inner(dir, data_dir, name, policy, kdf, Some((meta, now_ns)))
}

fn ensure_superuser_inner(
    dir: &FjallUserDirectory,
    data_dir: &Path,
    name: &str,
    policy: BootstrapPolicy<'_>,
    kdf: &KdfParams,
    token_record: Option<(&ServerMetaStore, u64)>,
) -> Result<BootstrapOutcome, BootstrapError> {
    let name = account_name(name)?;
    // Existence, not password login: an account that is quarantined or uses
    // keys only is hidden from `lookup_by_name`. An unloginable legacy
    // superuser still blocks bootstrap from granting another right.
    if let Some(id) = dir.user_id(&name) {
        let existing = dir.state_by_user_id(&id);
        if existing.as_ref().is_some_and(|state| state.disabled) {
            return Ok(BootstrapOutcome::DisabledNameExists {
                existing_name: name,
            });
        }
        return Ok(if dir.has_superuser() {
            BootstrapOutcome::AlreadyExists
        } else {
            BootstrapOutcome::NoSuperuser {
                existing_name: name,
                login_form: true,
            }
        });
    }
    let names = dir.superuser_names()?;
    if !names.is_empty() || dir.has_superuser() {
        let all = dir.list_all()?;
        let mut names_for_warning = names.clone();
        names_for_warning.extend(
            all.iter()
                .filter(|(_, state)| state.disabled)
                .map(|(_, state)| state.username.clone()),
        );
        names_for_warning.sort_unstable();
        names_for_warning.dedup();
        let disabled_names: Vec<String> = all
            .iter()
            .filter(|(_, state)| state.disabled)
            .map(|(_, state)| state.username.clone())
            .collect();
        let non_login_names = names
            .iter()
            .filter(|stored| !account_name(stored).is_ok_and(|normalized| normalized == **stored))
            .cloned()
            .collect();
        return Ok(BootstrapOutcome::SuperuserExists {
            names: names_for_warning,
            disabled_names,
            non_login_names,
        });
    }
    // Old records may have names outside the form a login looks for. Do not
    // shadow them with a canonical account or rewrite their stored identity.
    let existing = dir.list_all()?.into_iter().find_map(|(_, state)| {
        account_name(&state.username)
            .is_ok_and(|stored| stored == name)
            .then_some((state.username, state.disabled))
    });
    if let Some((existing_name, disabled)) = existing {
        if disabled {
            return Ok(BootstrapOutcome::DisabledNameExists { existing_name });
        }
        let login_form = account_name(&existing_name).is_ok_and(|stored| stored == existing_name);
        return Ok(BootstrapOutcome::NoSuperuser {
            existing_name,
            login_form,
        });
    }

    if let Some((meta, now_ns)) = token_record {
        let prior = meta.read_bootstrap_token_state(now_ns)?;
        if prior.active {
            let Some(owner) = prior.username.as_deref() else {
                return Err(BootstrapError::TokenOutstanding("unknown owner".to_owned()));
            };
            if dir.user_id(owner).is_some() {
                return Err(BootstrapError::TokenOutstanding(owner.to_owned()));
            }
            match meta.bootstrap_token_file_record()? {
                Some((path, recorded_hash)) => {
                    let ours = match matching_bootstrap_token_file(&path, &recorded_hash)? {
                        None => true,
                        Some(matches) => {
                            matches
                                && is_token_file_of(&path, data_dir)
                                && (remove_matching_bootstrap_token_file(&path, &recorded_hash)?
                                    || !path.exists())
                        }
                    };
                    if !ours {
                        return Err(BootstrapError::TokenOutstanding(owner.to_owned()));
                    }
                }
                None if data_dir.join(BOOTSTRAP_TOKEN_FILE).exists() => {
                    return Err(BootstrapError::TokenOutstanding(owner.to_owned()));
                }
                None => {}
            }
            meta.consume_bootstrap_token()?;
        }
    }

    // Materialise the password — either supplied or generated.
    let mut password_buf: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::new());
    let mut token_path_override: Option<PathBuf> = None;
    let token_str: Option<String> = match policy {
        BootstrapPolicy::Password(p) => {
            password_buf.extend_from_slice(p);
            None
        }
        BootstrapPolicy::RandomToken(override_path) => {
            // 32 random bytes -> ~43 char base64-url-no-pad.
            let raw: [u8; 32] = try_random_array().map_err(ConnectError::from)?;
            let token = URL_SAFE_NO_PAD.encode(raw);
            password_buf.extend_from_slice(token.as_bytes());
            token_path_override = override_path;
            Some(token)
        }
    };

    let record = password_verifier(&password_buf, kdf)?;

    // The token file comes first (only in RandomToken mode): an account whose
    // password was never written anywhere cannot be used, and the next start
    // would find it and create no other.
    let mut new_token_record = false;
    let token_path = if let Some(tok) = &token_str {
        let path = token_path_override.unwrap_or_else(|| data_dir.join(BOOTSTRAP_TOKEN_FILE));
        if let Some(parent) = path.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent)?;
            }
        }
        // The token path is exclusive: never unlink a pre-existing file that
        // may belong to an operator or to another still-valid bootstrap token.
        create_secret_file(&path, tok.as_bytes())?;
        if let Some((meta, now_ns)) = token_record {
            if let Err(error) = meta.set_bootstrap_token(
                &name,
                sha256(tok.as_bytes()),
                now_ns.saturating_add(BOOTSTRAP_TOKEN_TTL_NS),
                path.clone(),
            ) {
                let _ = remove_matching_bootstrap_token_file(&path, &sha256(tok.as_bytes()));
                return Err(error.into());
            }
            new_token_record = true;
        }
        Some(path)
    } else {
        None
    };

    let account_exists = dir.user_id(&name).is_some();
    if let Err(error) = dir.insert_superuser(name.clone(), record) {
        // If the account write committed but its fsync failed, this verifier
        // remains paired with the already-durable file and metadata. Otherwise
        // remove only the file we created and consume its lifecycle row.
        let token_still_works = token_str.as_ref().is_some_and(|token| {
            dir.lookup_by_name(&name).is_some_and(|stored| {
                DerivedKeys::derive(token.as_bytes(), &stored.salt, &stored.kdf_params).is_ok_and(
                    |derived| constant_time_eq(&derived.stored_key.0, &stored.stored_key.0),
                )
            })
        });
        if !token_still_works {
            if let (Some(path), Some(token)) = (token_path.as_ref(), token_str.as_ref()) {
                let _ = remove_matching_bootstrap_token_file(path, &sha256(token.as_bytes()));
            }
            if new_token_record {
                if let Some((meta, _)) = token_record {
                    if !account_exists {
                        let _ = meta.consume_bootstrap_token();
                    }
                }
            }
        }
        return Err(error.into());
    }

    Ok(BootstrapOutcome::Created {
        token: token_str,
        token_path,
    })
}

/// Whether `path` is the token file of `data_dir`. One folder has several
/// spellings (relative, a short Windows name), and a record keeps the one of the
/// start that wrote it.
pub(crate) fn is_token_file_of(path: &Path, data_dir: &Path) -> bool {
    let folder = |dir: &Path| fs::canonicalize(dir).ok();
    path == data_dir.join(BOOTSTRAP_TOKEN_FILE)
        || (path
            .file_name()
            .is_some_and(|name| name == BOOTSTRAP_TOKEN_FILE)
            && path
                .parent()
                .and_then(folder)
                .is_some_and(|parent| Some(parent) == folder(data_dir)))
}

/// Verify that a tracked bootstrap-token path is an ordinary file of the
/// exact token size and still contains the recorded token. `None` means the
/// file is absent; a mismatching or non-regular file is never eligible for
/// deletion. The read is capped even if an unrelated path changes after its
/// metadata check.
pub(crate) fn matching_bootstrap_token_file(
    path: &Path,
    expected_hash: &[u8; 32],
) -> Result<Option<bool>, std::io::Error> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_file() || metadata.len() != 43 {
        return Ok(Some(false));
    }
    let mut contents = Vec::with_capacity(43);
    fs::File::open(path)?.take(44).read_to_end(&mut contents)?;
    if contents.len() != 43 {
        return Ok(Some(false));
    }
    Ok(Some(constant_time_eq(&sha256(&contents), expected_hash)))
}

/// Remove a tracked token file only if it still matches its recorded digest.
pub(crate) fn remove_matching_bootstrap_token_file(
    path: &Path,
    expected_hash: &[u8; 32],
) -> Result<bool, std::io::Error> {
    if matching_bootstrap_token_file(path, expected_hash)? != Some(true) {
        return Ok(false);
    }
    fs::remove_file(path)?;
    Ok(true)
}

/// SCRAM verifier of `password` under a fresh salt. Runs Argon2id on the
/// calling thread: boot and offline commands only.
pub(crate) fn password_verifier(password: &[u8], kdf: &KdfParams) -> ConnectResult<UserRecord> {
    let salt: [u8; 16] = try_random_array().map_err(ConnectError::from)?;
    let derived = DerivedKeys::derive(password, &salt, kdf)?;

    let mut server_key_z: Zeroizing<[u8; 32]> = Zeroizing::new([0u8; 32]);
    server_key_z.copy_from_slice(&derived.server_key[..]);

    Ok(UserRecord {
        salt,
        stored_key: derived.stored_key,
        server_key: server_key_z,
        kdf_params: *kdf,
        tickets_invalid_before_ns: 0,
    })
}

/// CR-A6: rotate `username`'s SCRAM credential to a fresh, random,
/// permanently-unknown value.
///
/// Called at BOTH points where an outstanding bootstrap token is consumed —
/// the first successful token login (`connection/handshake.rs`) and the
/// boot-time TTL sweep for an unused token (`server/server_server_launcher/launch.rs`) —
/// so the token stops working as the account's password the moment either
/// event fires, rather than continuing to function as a permanent
/// credential (the bug this fixes).
///
/// The random "password" fed into [`derive_scram_record_in`] is generated,
/// used once, and dropped immediately — it is never logged, returned, or
/// persisted anywhere; only the derived `stored_key`/`server_key` reach the
/// directory.
///
/// Only the verifier changes: neither the credential epoch nor the ticket
/// floor moves, so the session opened by the token login stays usable: through
/// it the administrator enrolls a key or creates a permanent superuser.
///
/// Best-effort and non-fatal by design, exactly like the token-file-delete
/// and `consume_bootstrap_token()` calls it sits next to at both call
/// sites: a rotation failure here must NOT abort an otherwise-successful
/// login or fail boot. Returns `Err` (for the caller to log) rather than
/// panicking; the caller decides how to surface it.
///
/// Residual (documented, not fixed): two near-simultaneous logins with the
/// same token can both pass SCRAM verification before either rotation
/// completes, since proof verification reads the CURRENT `stored_key` at
/// check time, which is still valid until this function's write lands. The
/// invariant this function provides is "the token stops working AFTER
/// rotation completes," not "exactly one concurrent use ever succeeds" —
/// that residual is acceptable and not worth distributed locking for.
pub(crate) async fn rotate_bootstrap_credential_to_random(
    user_dir: &FjallUserDirectory,
    username: &str,
    kdf: KdfParams,
    _now_ns: u64,
) -> Result<(), String> {
    // 32 random bytes -> ~43 char base64-url-no-pad, same shape as the
    // original token — length doesn't matter here since Argon2id hashes it
    // regardless, but reusing the same encoding keeps this obviously
    // parallel to the token-generation code above.
    let raw: [u8; 32] = try_random_array().map_err(|e| e.to_string())?;
    let random_password = URL_SAFE_NO_PAD.encode(raw);
    let record = derive_scram_record_in(user_dir.background_jobs(), random_password, kdf).await?;
    user_dir
        .replace_verifier(username, &record)
        .map_err(|e| e.to_string())
}

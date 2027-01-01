//! Authentication-key admin operations on
//! [`FjallUserDirectory`](super::FjallUserDirectory): enrollment, revocation,
//! usage timestamps, credential metadata, password-login gating, and
//! account-wide credential quarantine — each mutation writes its data plus
//! one append-only audit record in a single atomic fjall batch, fsync'd
//! before the call returns. Declared as a child module of `directory` so it
//! can see the type's private fields and helpers.

use std::collections::{BTreeMap, BTreeSet};

use fjall::PersistMode;
use shamir_connect::common::crypto::try_random_array;
use shamir_connect::common::error::{Error, Result};
use shamir_connect::server::admin::ActiveKeys;
use shamir_connect::server::changepw::ChangePwApply;
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::audit::{decode_auth_key_audit, encode_auth_key_audit, AuthKeyAuditTarget};
use crate::auth_keys::record::{
    auth_key_fingerprint, decode_auth_key, encode_auth_key, encode_auth_key_key, is_valid_kid,
    AUTH_KEY_RECORD_VERSION, MAX_ACTIVE_AUTH_KEYS_PER_USER, MAX_AUTH_KEY_LABEL_BYTES,
    MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER,
};
use crate::auth_keys::{
    AuthCredentialMetadata, AuthKeyAuditAction, AuthKeyAuditRecord, AuthKeyEnrollError,
    AuthKeyEnrollment, AuthKeyEnrollmentOutcome, AuthKeyRecord, AuthKeyRevocationOutcome,
    AuthKeyRevokeError,
};
use crate::user_directory::record::{strict_decode_user, PersistedUser};

use super::FjallUserDirectory;

/// Maximum audit-actor string length.
const MAX_ACTOR_BYTES: usize = 128;
/// Kid-collision probe retry budget (2^-128 per attempt — pure headroom).
const KID_MINT_ATTEMPTS: u32 = 16;

impl FjallUserDirectory {
    /// List the active keys and up to 256 most recently revoked keys for
    /// `username`, in fjall key order. Unknown user is `UserNotFound`.
    pub fn list_auth_keys(&self, username: &str) -> Result<Vec<AuthKeyRecord>> {
        let (user_id, _) = self.load_user_for_auth_key_op(username)?;
        self.list_auth_key_records(&user_id)
    }

    /// List every active key and up to 256 most recently revoked keys for
    /// `user_id`, in fjall key order. Legacy directories may contain more than
    /// the current enrollment limit of eight active keys.
    ///
    /// For ordinary state (8 active + 256 revoked), the full transport response
    /// with maximum-size fields and request id is 87,867 bytes; the test asserts
    /// actual codec output and compile-time checks the frame.
    pub fn list_auth_keys_by_user_id(&self, user_id: &[u8; 16]) -> Result<Vec<AuthKeyRecord>> {
        self.list_auth_key_records(user_id)
    }

    /// Read one key by `(user_id, kid)`. A malformed `kid` is "absent",
    /// not an error; a corrupt stored record fails closed.
    pub fn lookup_auth_key(&self, user_id: &[u8; 16], kid: &str) -> Result<Option<AuthKeyRecord>> {
        self.read_auth_key_record(user_id, kid)
    }

    /// Enroll a new authentication key for `username`. Idempotent on retry
    /// with the same (algorithm, public key): the existing ACTIVE record is
    /// returned with `created == false` and no write, no audit record.
    pub fn enroll_auth_key(
        &self,
        username: &str,
        algorithm: AuthKeyAlgorithm,
        public_key: &[u8],
        label: &str,
        actor: &str,
        now_ns: u64,
    ) -> Result<AuthKeyEnrollmentOutcome> {
        let request = AuthKeyEnrollment {
            username,
            algorithm,
            public_key,
            label,
            actor,
        };
        self.enroll(request, None, now_ns).map_err(|e| match e {
            AuthKeyEnrollError::Directory(e) => e,
            AuthKeyEnrollError::CredentialsChanged => {
                Error::InvalidInput("account credentials changed")
            }
        })
    }

    /// [`Self::enroll_auth_key`] that commits only while the account is still
    /// at `expected_epoch`, checked under the write lock.
    pub fn enroll_auth_key_at_epoch(
        &self,
        request: AuthKeyEnrollment<'_>,
        expected_epoch: u64,
        now_ns: u64,
    ) -> std::result::Result<AuthKeyEnrollmentOutcome, AuthKeyEnrollError> {
        self.enroll(request, Some(expected_epoch), now_ns)
    }

    fn enroll(
        &self,
        request: AuthKeyEnrollment<'_>,
        expected_epoch: Option<u64>,
        now_ns: u64,
    ) -> std::result::Result<AuthKeyEnrollmentOutcome, AuthKeyEnrollError> {
        let AuthKeyEnrollment {
            username,
            algorithm,
            public_key,
            label,
            actor,
        } = request;
        self.validate_actor(actor)?;
        self.validate_label(label)?;
        let fingerprint = auth_key_fingerprint(algorithm, public_key)?;

        let _index_refresh;
        let _guard = self.write_lock.lock();
        let (user_id, user) = self.load_user_for_auth_key_op(username)?;
        if expected_epoch.is_some_and(|epoch| epoch != user.credential_epoch) {
            return Err(AuthKeyEnrollError::CredentialsChanged);
        }
        let existing = self.list_auth_key_records(&user_id)?;

        // Idempotent retry: an ACTIVE record with identical key material
        // short-circuits before any state or audit write.
        if let Some(record) = existing.iter().find(|r| {
            r.is_active() && r.algorithm == algorithm && r.public_key.as_slice() == public_key
        }) {
            return Ok(AuthKeyEnrollmentOutcome {
                key: record.clone(),
                created: false,
            });
        }

        if user.disabled {
            return Err(
                Error::InvalidInput("disabled user cannot enroll authentication keys").into(),
            );
        }
        if user.credentials_quarantined {
            return Err(Error::InvalidInput("credentials are quarantined").into());
        }
        let active_count = existing.iter().filter(|record| record.is_active()).count();
        if active_count >= MAX_ACTIVE_AUTH_KEYS_PER_USER {
            return Err(Error::InvalidInput("maximum active authentication keys reached").into());
        }

        let kid = self.generate_unique_kid(&user_id)?;
        let record = AuthKeyRecord {
            record_version: AUTH_KEY_RECORD_VERSION,
            kid: kid.clone(),
            algorithm,
            public_key: public_key.to_vec(),
            fingerprint: fingerprint.clone(),
            label: label.to_string(),
            created_at_ns: now_ns,
            last_used_at_ns: None,
            revoked_at_ns: None,
            credential_version: user.credential_epoch,
        };
        let audit = AuthKeyAuditRecord::ok(
            self.next_audit_seq(),
            now_ns,
            actor,
            AuthKeyAuditAction::EnrollAuthKey,
            AuthKeyAuditTarget { user_id, username },
            Some((kid.as_str(), fingerprint.as_str())),
        );

        let value = encode_auth_key(&record)?;
        let key = encode_auth_key_key(&user_id, &record.kid);
        let mut batch = self.db.batch();
        self.stage_revoked_history_trim(&mut batch, &user_id, &[])?;
        batch.insert(&self.auth_keys, key.as_slice(), value.as_slice());
        self.stage_audit(&mut batch, &audit)?;
        _index_refresh = self.index_refresh_notice(user_id);
        self.commit_batch(batch)?;
        Ok(AuthKeyEnrollmentOutcome {
            key: record,
            created: true,
        })
    }

    /// Revoke an authentication key. Idempotent on an already-revoked key
    /// (`revoked == false`, no write, no audit). Refuses to revoke the user's
    /// last usable recovery credential (last active key with no usable
    /// password login).
    pub fn revoke_auth_key(
        &self,
        username: &str,
        kid: &str,
        actor: &str,
        now_ns: u64,
    ) -> std::result::Result<AuthKeyRevocationOutcome, AuthKeyRevokeError> {
        self.validate_actor(actor)?;
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();
        let (user_id, user) = self.load_user_for_auth_key_op(username)?;
        if user.credentials_quarantined {
            return Err(Error::InvalidInput("credentials are quarantined").into());
        }
        let Some(mut record) = self.read_auth_key_record(&user_id, kid)? else {
            return Err(Error::InvalidInput("unknown authentication key").into());
        };
        if record.revoked_at_ns.is_some() {
            return Ok(AuthKeyRevocationOutcome {
                key: record,
                revoked: false,
            });
        }

        let records = self.list_auth_key_records(&user_id)?;
        let active_count = records.iter().filter(|r| r.is_active()).count();
        let password_usable =
            !user.disabled && !user.password_login_disabled && !user.credentials_quarantined;
        if active_count <= 1 && !password_usable {
            return Err(AuthKeyRevokeError::LastRecoveryCredential);
        }

        record.revoked_at_ns = Some(self.next_revoked_at_ns(&user_id, now_ns)?);
        let revoked_at_ns = record.revoked_at_ns.expect("just assigned revocation time");
        fence.account(user_id);
        let value = encode_auth_key(&record)?;
        let key = encode_auth_key_key(&user_id, kid);
        let audit = AuthKeyAuditRecord::ok(
            self.next_audit_seq(),
            now_ns,
            actor,
            AuthKeyAuditAction::RevokeAuthKey,
            AuthKeyAuditTarget { user_id, username },
            Some((record.kid.as_str(), record.fingerprint.as_str())),
        );
        let mut batch = self.db.batch();
        batch.insert(&self.auth_keys, key.as_slice(), value.as_slice());
        let newly_revoked = [(record.kid.as_str(), revoked_at_ns)];
        self.stage_revoked_history_trim(&mut batch, &user_id, &newly_revoked)?;
        self.stage_audit(&mut batch, &audit)?;
        self.commit_batch(batch)?;
        Ok(AuthKeyRevocationOutcome {
            key: record,
            revoked: true,
        })
    }

    /// Record a usage timestamp on an active key (monotonic: an older or
    /// equal timestamp is a no-op). No audit record — usage timestamps are
    /// not security state. Returns whether the record was updated.
    pub fn record_auth_key_use(&self, user_id: &[u8; 16], kid: &str, now_ns: u64) -> Result<bool> {
        let _guard = self.write_lock.lock();
        let Some(mut record) = self.read_auth_key_record(user_id, kid)? else {
            return Ok(false);
        };
        if record.revoked_at_ns.is_some() {
            return Ok(false);
        }
        if record.last_used_at_ns.is_some_and(|t| t >= now_ns) {
            return Ok(false);
        }
        record.last_used_at_ns = Some(now_ns);
        let value = encode_auth_key(&record)?;
        let key = encode_auth_key_key(user_id, kid);
        self.auth_keys
            .insert(key.as_slice(), value.as_slice())
            .map_err(|e| Error::Encoding(format!("fjall: insert: {e}")))?;
        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;
        Ok(true)
    }

    /// Credential-lifecycle metadata for `username` (`None` if unknown).
    pub fn auth_credential_metadata(
        &self,
        username: &str,
    ) -> Result<Option<AuthCredentialMetadata>> {
        let blob = match self.read_blob(username)? {
            Some(b) => b,
            None => return Ok(None),
        };
        let user: PersistedUser = strict_decode_user(&blob)
            .map_err(|e| Error::Encoding(format!("auth metadata: decode user: {e}")))?;
        Ok(Some(Self::credential_metadata_of(&user)))
    }

    /// Whether password login may be attempted for `username` (false for unknown).
    pub fn password_login_enabled(&self, username: &str) -> Result<bool> {
        Ok(self
            .auth_credential_metadata(username)?
            .is_some_and(|metadata| metadata.password_login_enabled()))
    }

    /// Enable/disable password login for `username`. Disabling requires at
    /// least one ACTIVE authentication key so the account cannot lock itself
    /// out; either change bumps `credential_epoch` (the keys move with it) and
    /// invalidates existing tickets. Idempotent at the requested state
    /// (`Ok(false)`).
    pub fn set_password_login_disabled(
        &self,
        username: &str,
        disabled: bool,
        actor: &str,
        now_ns: u64,
    ) -> Result<bool> {
        self.validate_actor(actor)?;
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();
        let (user_id, mut user) = self.load_user_for_auth_key_op(username)?;
        if user.password_login_disabled == disabled {
            return Ok(false);
        }
        if disabled {
            let records = self.list_auth_key_records(&user_id)?;
            if !records.iter().any(|record| record.is_active()) {
                return Err(Error::InvalidInput(
                    "cannot disable password login without an active authentication key",
                ));
            }
        }
        user.password_login_disabled = disabled;
        let old_epoch = user.credential_epoch;
        user.credential_epoch = old_epoch.saturating_add(1);
        if now_ns > user.tickets_invalid_before_ns {
            user.tickets_invalid_before_ns = now_ns;
        }
        let action = if disabled {
            AuthKeyAuditAction::DisablePasswordLogin
        } else {
            AuthKeyAuditAction::EnablePasswordLogin
        };
        let audit = self.account_audit(&user_id, username, actor, now_ns, action);
        fence.account(user_id);
        let mut batch = self.db.batch();
        self.stage_account(&mut batch, username, &user, old_epoch)?;
        self.stage_audit(&mut batch, &audit)?;
        self.commit_batch(batch)?;
        self.update_cache(&user_id, user.tickets_invalid_before_ns);
        Ok(true)
    }

    /// Quarantine (disable) every credential in the directory — the
    /// account-takeover response. Keys are revoked in the same batch: they
    /// never come back. Idempotent: users already quarantined are skipped, so
    /// a fully-quarantined directory writes nothing (`Ok(0)`). Returns the
    /// number of accounts changed.
    pub fn quarantine_all_credentials(&self, actor: &str, now_ns: u64) -> Result<usize> {
        self.validate_actor(actor)?;
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();

        let mut batch = self.db.batch();
        let mut changed = 0usize;
        let mut cache_updates: Vec<([u8; 16], u64)> = Vec::new();

        for guard in self.users.iter() {
            let (name, blob) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth quarantine: users iteration: {e}")))?;
            let username = String::from_utf8_lossy(name.as_ref()).into_owned();
            let Ok(mut user) = strict_decode_user(blob.as_ref()) else {
                continue;
            };
            let Some(user_id) = user.user_id_array() else {
                continue;
            };
            if user.credentials_quarantined {
                continue;
            }
            user.credentials_quarantined = true;
            user.credential_epoch = user.credential_epoch.saturating_add(1);
            if now_ns > user.tickets_invalid_before_ns {
                user.tickets_invalid_before_ns = now_ns;
            }
            let bytes = rmp_serde::to_vec_named(&user)
                .map_err(|e| Error::Encoding(format!("auth quarantine: rmp encode: {e}")))?;
            let mut audit = self.account_audit(
                &user_id,
                &username,
                actor,
                now_ns,
                AuthKeyAuditAction::QuarantineCredentials,
            );
            let (revoked, revoked_kids) = self.stage_revoked_keys(&mut batch, &user_id, now_ns)?;
            audit.revoked_keys = Some(revoked as u64);
            audit.revoked_kids = Some(revoked_kids);
            batch.insert(&self.users, name.as_ref(), bytes.as_slice());
            self.stage_audit(&mut batch, &audit)?;
            cache_updates.push((user_id, user.tickets_invalid_before_ns));
            fence.account(user_id);
            changed += 1;
        }

        if changed == 0 {
            return Ok(0);
        }
        self.commit_batch(batch)?;
        for (id, floor) in &cache_updates {
            self.update_cache(id, *floor);
        }
        Ok(changed)
    }

    /// Release the credential quarantine for one account (post-incident
    /// recovery). The snapshot's password and keys may have leaked before the
    /// restore, so ONE batch installs `verifier` as the password (with password
    /// login enabled), revokes the keys, lifts the quarantine, bumps the epoch
    /// and invalidates tickets. Idempotent when not quarantined (`Ok(false)`,
    /// nothing written).
    pub fn release_credential_quarantine(
        &self,
        username: &str,
        verifier: &UserRecord,
        actor: &str,
        now_ns: u64,
    ) -> Result<bool> {
        self.validate_actor(actor)?;
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();
        let (user_id, mut user) = self.load_user_for_auth_key_op(username)?;
        if !user.credentials_quarantined {
            return Ok(false);
        }
        user.set_verifier(verifier);
        user.password_chosen = true;
        user.password_login_disabled = false;
        user.credentials_quarantined = false;
        user.credential_epoch = user.credential_epoch.saturating_add(1);
        if now_ns > user.tickets_invalid_before_ns {
            user.tickets_invalid_before_ns = now_ns;
        }
        let action = AuthKeyAuditAction::ReleaseQuarantine;
        let mut batch = self.db.batch();
        self.stage_account(&mut batch, username, &user, user.credential_epoch)?;
        let (revoked, revoked_kids) = self.stage_revoked_keys(&mut batch, &user_id, now_ns)?;
        let mut audit = self.account_audit(&user_id, username, actor, now_ns, action);
        audit.revoked_keys = Some(revoked as u64);
        audit.revoked_kids = Some(revoked_kids);
        self.stage_audit(&mut batch, &audit)?;
        self.commit_batch(batch)?;
        self.update_cache(&user_id, user.tickets_invalid_before_ns);
        Ok(true)
    }

    /// A new way into one superuser account: ONE batch installs `verifier` as a
    /// password the owner has not chosen (password login enabled), lifts a
    /// quarantine, revokes the keys, bumps the epoch, invalidates sessions and
    /// tickets and writes the audit record. Refuses any other account and a
    /// disabled one. Returns how many keys were revoked.
    pub fn reset_superuser_access(
        &self,
        username: &str,
        verifier: &UserRecord,
        actor: &str,
        now_ns: u64,
    ) -> Result<usize> {
        self.validate_actor(actor)?;
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();
        let (user_id, mut user) = self.load_user_for_auth_key_op(username)?;
        if !user.superuser || user.disabled {
            return Err(Error::InvalidInput("not an enabled superuser"));
        }
        user.set_verifier(verifier);
        user.password_chosen = false;
        user.password_login_disabled = false;
        user.credentials_quarantined = false;
        user.credential_epoch = user.credential_epoch.saturating_add(1);
        if now_ns > user.tickets_invalid_before_ns {
            user.tickets_invalid_before_ns = now_ns;
        }
        fence.account(user_id);
        let mut batch = self.db.batch();
        self.stage_account(&mut batch, username, &user, user.credential_epoch)?;
        let (revoked, revoked_kids) = self.stage_revoked_keys(&mut batch, &user_id, now_ns)?;
        let action = AuthKeyAuditAction::RecoverSuperuser;
        let mut audit = self.account_audit(&user_id, username, actor, now_ns, action);
        audit.revoked_keys = Some(revoked as u64);
        audit.revoked_kids = Some(revoked_kids);
        self.stage_audit(&mut batch, &audit)?;
        self.commit_batch(batch)?;
        self.update_cache(&user_id, user.tickets_invalid_before_ns);
        Ok(revoked)
    }

    /// The password change of a bootstrap-token session: like
    /// `update_credentials`, but refused once the account has a password of
    /// its own. The check and the write share the write lock and the batch,
    /// so exactly one of any concurrent calls succeeds, also across restarts.
    pub fn set_initial_password(
        &self,
        username: &str,
        new: ChangePwApply,
        active_keys: ActiveKeys,
        now_ns: u64,
    ) -> Result<()> {
        self.commit_password_change(username, new, active_keys, true, now_ns)
    }

    /// Install the new password verifier and apply `active_keys` in ONE batch
    /// with the audit record, so no failure can split them. The ticket floor
    /// moves in the same write: a ticket minted under the old password never
    /// outlives it. `initial` requires that no password has been chosen yet.
    pub(super) fn commit_password_change(
        &self,
        username: &str,
        new: ChangePwApply,
        active_keys: ActiveKeys,
        initial: bool,
        now_ns: u64,
    ) -> Result<()> {
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();
        let (user_id, mut user) = self.load_user_for_auth_key_op(username)?;
        if initial && user.password_chosen {
            return Err(Error::InvalidInput(
                "the account already has a password of its own",
            ));
        }
        user.password_chosen = true;
        let old_epoch = user.credential_epoch;
        user.salt = new.salt.to_vec();
        user.stored_key = new.stored_key.0.to_vec();
        user.server_key = new.server_key.to_vec();
        user.kdf_params = (&new.kdf_params).into();
        user.credential_epoch = old_epoch.saturating_add(1);
        if now_ns > user.tickets_invalid_before_ns {
            user.tickets_invalid_before_ns = now_ns;
        }
        fence.account(user_id);
        let mut batch = self.db.batch();
        let (action, revoked_keys, revoked_kids) = match active_keys {
            ActiveKeys::Keep => {
                self.stage_account(&mut batch, username, &user, old_epoch)?;
                let action = if initial {
                    AuthKeyAuditAction::SetInitialPasswordKeptKeys
                } else {
                    AuthKeyAuditAction::ChangePasswordKeptKeys
                };
                (action, None, None)
            }
            ActiveKeys::Revoke => {
                // The same epoch on both sides: the keys are revoked, never moved.
                self.stage_account(&mut batch, username, &user, user.credential_epoch)?;
                let (revoked, revoked_kids) =
                    self.stage_revoked_keys(&mut batch, &user_id, now_ns)?;
                let action = if initial {
                    AuthKeyAuditAction::SetInitialPasswordRevokedKeys
                } else {
                    AuthKeyAuditAction::ChangePasswordRevokedKeys
                };
                (action, Some(revoked as u64), Some(revoked_kids))
            }
        };
        let mut audit = self.account_audit(&user_id, username, username, now_ns, action);
        audit.revoked_keys = revoked_keys;
        audit.revoked_kids = revoked_kids;
        self.stage_audit(&mut batch, &audit)?;
        self.commit_batch(batch)?;
        self.update_cache(&user_id, user.tickets_invalid_before_ns);
        Ok(())
    }

    /// All auth-key audit records, in key (sequence) order. Malformed keys,
    /// undecodable values, or seq/key disagreements fail closed.
    pub fn list_auth_key_audit_records(&self) -> Result<Vec<AuthKeyAuditRecord>> {
        let mut out = Vec::new();
        for guard in self.auth_audit.iter() {
            let (key, value) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth audit: iteration: {e}")))?;
            if key.len() != 8 {
                return Err(Error::Encoding("auth audit: malformed key".to_string()));
            }
            let mut seq_bytes = [0u8; 8];
            seq_bytes.copy_from_slice(&key);
            let seq = u64::from_be_bytes(seq_bytes);
            let record = decode_auth_key_audit(value.as_ref())?;
            if record.seq != seq {
                return Err(Error::Encoding("auth audit: seq mismatch".to_string()));
            }
            out.push(record);
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Private helpers
    // ------------------------------------------------------------------

    /// Validate an audit actor string: non-empty, bounded, no control chars.
    fn validate_actor(&self, actor: &str) -> Result<()> {
        if actor.is_empty() || actor.len() > MAX_ACTOR_BYTES || actor.chars().any(char::is_control)
        {
            return Err(Error::InvalidInput("invalid audit actor"));
        }
        Ok(())
    }

    /// Validate a caller-supplied key label: bounded, no control chars.
    fn validate_label(&self, label: &str) -> Result<()> {
        if label.len() > MAX_AUTH_KEY_LABEL_BYTES {
            return Err(Error::InvalidInput("auth key label too long"));
        }
        if label.chars().any(char::is_control) {
            return Err(Error::InvalidInput("auth key label has control characters"));
        }
        Ok(())
    }

    /// Snapshot of the credential-lifecycle fields of one user record.
    fn credential_metadata_of(user: &PersistedUser) -> AuthCredentialMetadata {
        AuthCredentialMetadata {
            credential_epoch: user.credential_epoch,
            password_login_disabled: user.password_login_disabled,
            credentials_quarantined: user.credentials_quarantined,
            imported_disabled: user.disabled,
        }
    }

    /// Load and strictly decode a user record for a key-admin operation,
    /// failing `UserNotFound` / `Encoding` exactly like the other admin ops.
    fn load_user_for_auth_key_op(&self, username: &str) -> Result<([u8; 16], PersistedUser)> {
        let blob = match self.read_blob(username)? {
            Some(b) => b,
            None => return Err(Error::UserNotFound),
        };
        let user: PersistedUser = strict_decode_user(&blob)
            .map_err(|e| Error::Encoding(format!("auth key op: decode user: {e}")))?;
        let user_id = user
            .user_id_array()
            .ok_or_else(|| Error::Encoding("auth key op: corrupt user_id".to_string()))?;
        Ok((user_id, user))
    }

    /// Read one stored key record; a malformed `kid` maps to `None` (never
    /// an error), a corrupt stored record fails closed.
    fn read_auth_key_record(&self, user_id: &[u8; 16], kid: &str) -> Result<Option<AuthKeyRecord>> {
        if !is_valid_kid(kid) {
            return Ok(None);
        }
        let key = encode_auth_key_key(user_id, kid);
        let entry = self
            .auth_keys
            .get(key.as_slice())
            .map_err(|e| Error::Encoding(format!("auth keys: get: {e}")))?;
        entry.map(|v| decode_auth_key(kid, v.as_ref())).transpose()
    }

    /// Return all active keys and at most the 256 newest revoked records, in
    /// key-id order. Fail closed on undecodable data without deleting legacy
    /// records during the read. Active legacy records are not rejected here;
    /// only new enrollment is subject to the current limit of eight.
    pub(super) fn list_auth_key_records(&self, user_id: &[u8; 16]) -> Result<Vec<AuthKeyRecord>> {
        let mut active = Vec::new();
        let mut retained: BTreeMap<(u64, String), AuthKeyRecord> = BTreeMap::new();
        for guard in self.auth_keys.prefix(&user_id[..]) {
            let (key, value) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth keys: iteration: {e}")))?;
            let kid = std::str::from_utf8(
                key.as_ref()
                    .get(user_id.len()..)
                    .ok_or_else(|| Error::Encoding("auth keys: malformed key".to_string()))?,
            )
            .map_err(|_| Error::Encoding("auth keys: malformed key".to_string()))?;
            let record = decode_auth_key(kid, value.as_ref())?;
            let Some(revoked_at) = record.revoked_at_ns else {
                active.push(record);
                continue;
            };
            retained.insert((revoked_at, record.kid.clone()), record);
            if retained.len() > MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER {
                retained.pop_first();
            }
        }
        let mut records = active;
        records.extend(retained.into_values());
        records.sort_by(|left, right| left.kid.cmp(&right.kid));
        Ok(records)
    }

    /// Run after every active write-ref update. Newly revoked records are
    /// supplied because their updated values are still only in `batch`.
    pub(super) fn stage_revoked_history_trim(
        &self,
        batch: &mut fjall::OwnedWriteBatch,
        user_id: &[u8; 16],
        newly_revoked: &[(&str, u64)],
    ) -> Result<()> {
        // The directory lock serializes all production credential mutations,
        // so both passes observe one stable set while drops share the write batch.
        let revoked_at_by_kid: BTreeMap<&str, u64> = newly_revoked.iter().copied().collect();
        let mut retained: BTreeSet<(u64, String)> = BTreeSet::new();
        for guard in self.auth_keys.prefix(&user_id[..]) {
            let (key, value) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth keys: iteration: {e}")))?;
            let kid = key
                .as_ref()
                .get(user_id.len()..)
                .and_then(|kid| std::str::from_utf8(kid).ok());
            let Some(Ok(record)) = kid.map(|kid| decode_auth_key(kid, value.as_ref())) else {
                continue;
            };
            let revoked_at = record
                .revoked_at_ns
                .or_else(|| revoked_at_by_kid.get(record.kid.as_str()).copied());
            if let Some(revoked_at) = revoked_at {
                retained.insert((revoked_at, record.kid));
                if retained.len() > MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER {
                    retained.pop_first();
                }
            }
        }
        for guard in self.auth_keys.prefix(&user_id[..]) {
            let (key, value) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth keys: iteration: {e}")))?;
            let kid = key
                .as_ref()
                .get(user_id.len()..)
                .and_then(|kid| std::str::from_utf8(kid).ok());
            let Some(Ok(record)) = kid.map(|kid| decode_auth_key(kid, value.as_ref())) else {
                continue;
            };
            let Some(revoked_at) = record
                .revoked_at_ns
                .or_else(|| revoked_at_by_kid.get(record.kid.as_str()).copied())
            else {
                continue;
            };
            if !retained.contains(&(revoked_at, record.kid)) {
                batch.remove(&self.auth_keys, key.as_ref());
            }
        }
        Ok(())
    }

    /// Mint a `kid` that collides with no persisted record, including revoked
    /// records that a later lifecycle batch may trim.
    fn generate_unique_kid(&self, user_id: &[u8; 16]) -> Result<String> {
        for _ in 0..KID_MINT_ATTEMPTS {
            let bytes: [u8; 16] = try_random_array::<16>()?;
            let kid = format!("k-{}", hex::encode(bytes));
            let key = encode_auth_key_key(user_id, &kid);
            let taken = self
                .auth_keys
                .contains_key(key.as_slice())
                .map_err(|e| Error::Encoding(format!("auth keys: contains_key: {e}")))?;
            if !taken {
                return Ok(kid);
            }
        }
        Err(Error::Encoding(
            "auth key kid mint: exhausted retry budget".to_string(),
        ))
    }

    /// Find a revocation timestamp strictly newer than all persisted revoked
    /// keys. A backwards wall clock cannot make a just-revoked key eligible
    /// for history trimming. If the persisted clock is exhausted, fail closed.
    fn next_revoked_at_ns(&self, user_id: &[u8; 16], now_ns: u64) -> Result<u64> {
        let records = self.list_auth_key_records(user_id)?;
        let newest = records
            .iter()
            .filter_map(|record| record.revoked_at_ns)
            .max();
        let after_newest = newest
            .map(|at| {
                at.checked_add(1)
                    .ok_or_else(|| Error::Encoding("auth keys: revocation time exhausted".into()))
            })
            .transpose()?;
        Ok(after_newest.map_or(now_ns, |at| now_ns.max(at)))
    }

    /// Audit record of an account-wide change, with a reserved sequence.
    fn account_audit(
        &self,
        user_id: &[u8; 16],
        username: &str,
        actor: &str,
        now_ns: u64,
        action: AuthKeyAuditAction,
    ) -> AuthKeyAuditRecord {
        AuthKeyAuditRecord::ok(
            self.next_audit_seq(),
            now_ns,
            actor,
            action,
            AuthKeyAuditTarget {
                user_id: *user_id,
                username,
            },
            None,
        )
    }

    /// Append one audit record to the shared batch (key = BE seq).
    fn stage_audit(
        &self,
        batch: &mut fjall::OwnedWriteBatch,
        record: &AuthKeyAuditRecord,
    ) -> Result<()> {
        let value = encode_auth_key_audit(record)?;
        let key = record.seq.to_be_bytes();
        batch.insert(&self.auth_audit, &key[..], value.as_slice());
        Ok(())
    }
}

#[cfg(test)]
mod tests;

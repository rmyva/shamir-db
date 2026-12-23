//! Password change over a live session (spec §12.5): challenge, then the proof
//! of the old password together with the new credentials.

use shamir_connect::client::changepw::{build_request, try_build_challenge_request};
use shamir_connect::common::kdf_params::{validate_client_kdf_safe, KdfParams};
use shamir_connect::common::password::validate_password;
use shamir_connect::common::username::NormalizedUsername;
use shamir_query_types::wire::{ActiveKeysChoice, ChangePasswordSecrets, DbRequest, DbResponse};
use zeroize::{Zeroize, Zeroizing};

use crate::client::Client;
use crate::error::{ClientError, CloseCause};

/// The verify request; its secret bytes are wiped on every path.
struct VerifyRequest(DbRequest);

impl Drop for VerifyRequest {
    fn drop(&mut self) {
        if let DbRequest::ChangePasswordVerify(secrets) = &mut self.0 {
            secrets.client_proof_old.zeroize();
            secrets.new_salt.zeroize();
            secrets.new_stored_key.zeroize();
            secrets.new_server_key.zeroize();
        }
    }
}

impl Client {
    /// Change the password of this session's account. `active_keys` says what
    /// happens to the account's login keys: `KeepActive` leaves them usable,
    /// `RevokeAll` revokes every one. There is no default.
    ///
    /// On success the server has ended every session of the account, this one
    /// included: the client is closed, further calls fail with
    /// [`ClientError::ConnectionClosed`]`(`[`CloseCause::PasswordChanged`]`)`,
    /// and the next step is a new login with the new password.
    ///
    /// Both passwords and the derived keys are wiped on every path. A new
    /// password outside the policy is [`ClientError::InvalidPassword`] and
    /// nothing is sent; a wrong old password is the server's `access_denied`.
    ///
    /// In a session opened with the server's one-time bootstrap token,
    /// `old_password` is that token: this is how the first administrator
    /// chooses a password, once.
    ///
    /// cancel-safe: NO. A timeout or a cancel after the second request leaves
    /// the outcome unknown: log in to find out which password works.
    pub async fn change_password(
        &self,
        old_password: Zeroizing<Vec<u8>>,
        new_password: Zeroizing<Vec<u8>>,
        active_keys: ActiveKeysChoice,
    ) -> Result<(), ClientError> {
        let account = self
            .account
            .as_deref()
            .ok_or(ClientError::PrimaryLoginRequired)?;
        let username = NormalizedUsername::from_raw(account)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        validate_password(&new_password).map_err(|error| match error {
            shamir_connect::Error::InvalidPassword(reason) => ClientError::InvalidPassword(reason),
            other => ClientError::handshake_with("new password", other),
        })?;

        let client_nonce_cp = try_build_challenge_request()
            .map_err(|e| ClientError::handshake_with("client nonce generation", e))?;
        let challenge = DbRequest::ChangePasswordChallenge {
            client_nonce_cp: client_nonce_cp.to_vec(),
        };
        let DbResponse::ChangePasswordChallenge {
            server_nonce_cp,
            salt,
            kdf_memory_kb,
            kdf_time,
            kdf_parallelism,
            kdf_argon2_version,
        } = self.roundtrip(&challenge).await?
        else {
            return Err(ClientError::Protocol(
                "expected ChangePasswordChallenge response".into(),
            ));
        };
        let server_nonce_cp: [u8; 32] = server_nonce_cp
            .try_into()
            .map_err(|_| ClientError::Protocol("server_nonce_cp size".into()))?;
        let salt: [u8; 16] = salt
            .try_into()
            .map_err(|_| ClientError::Protocol("salt size".into()))?;
        let kdf = KdfParams {
            memory_kb: kdf_memory_kb,
            time: kdf_time,
            parallelism: kdf_parallelism,
            argon2_version: kdf_argon2_version,
        };
        // The same client-side cost cap as at login.
        validate_client_kdf_safe(&kdf).map_err(|_| {
            ClientError::handshake_with("kdf params", shamir_connect::Error::KdfParamsRejected)
        })?;

        let session_id = Zeroizing::new(*self.internal_identity);
        let binding = self.binding;
        // Two Argon2id derivations: off the async workers.
        let verify = tokio::task::spawn_blocking(move || {
            let mut old_password = old_password;
            let mut new_password = new_password;
            let mut request = build_request(
                &username,
                &session_id,
                &client_nonce_cp,
                &server_nonce_cp,
                &salt,
                kdf,
                binding.transport,
                binding.mode,
                &binding.exporter,
                &mut old_password,
                &mut new_password,
                // The server stores the current parameters with the new keys.
                kdf,
            )?;
            let verify = VerifyRequest(DbRequest::ChangePasswordVerify(ChangePasswordSecrets {
                client_proof_old: request.client_proof_old.to_vec(),
                new_salt: request.new_salt.to_vec(),
                new_stored_key: request.new_stored_key.to_vec(),
                new_server_key: request.new_server_key.to_vec(),
                active_keys,
            }));
            request.client_proof_old.zeroize();
            request.new_stored_key.zeroize();
            request.new_server_key.zeroize();
            Ok::<_, shamir_connect::Error>(verify)
        })
        .await
        .map_err(|e| ClientError::handshake_with("Argon2 spawn_blocking", e))?
        .map_err(|e| ClientError::handshake_with(e.to_string(), e))?;

        let reply = self.roundtrip(&verify.0).await?;
        drop(verify);
        match reply {
            DbResponse::ChangePasswordOk => {
                self.state.shutdown(CloseCause::PasswordChanged);
                Ok(())
            }
            _ => Err(ClientError::Protocol(
                "expected ChangePasswordOk response".into(),
            )),
        }
    }
}

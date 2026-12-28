//! SCRAM-Argon2id login flow with mandatory session activation (lane 2).
//!
//! Adapts the previous top-level `run_handshake`: decode `auth_init`,
//! version / nonce / username / binding-mode gates, identity snapshot,
//! lockout pre-check, signed challenge, proof verify, fail-closed
//! bootstrap-TTL gate. On a valid proof the recovered SCRAM client key
//! drives a mandatory holder-key activation exchange before the session
//! family is opened, the legacy session is admitted, and the
//! activation-grant frame is emitted.

use shamir_connect::common::auth_message::{AuthMessage, AuthMessageInputs};
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::scram::verify_client_proof_recover_key;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::{BindingMode, ProtocolVersion};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::frames::activation::{
    ActivationChallengeFrame, ActivationConfirmFrame, ActivationGrantFrame,
};
use shamir_connect::frames::session::SessionGrant;
use shamir_connect::server::activation::{ActivationBinding, ActivationServer};
use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::admission::{Admission, AdmitReject};
use shamir_connect::server::family::snapshot::{NewFamily, SESSION_ABSOLUTE_TTL_NS};
use shamir_connect::server::handshake::{
    AuthInitView, AuthOkView, ProofOutcome, ServerHandshake, SESSION_MAX_AGE_NS,
};
use shamir_connect::server::lockout::{
    username_hash, FailureOutcome, PairKey, Subnet, BACKOFF_CAP_MS,
};
use shamir_connect::server::session::{Session, SessionPermissions, MAX_SESSIONS_PER_USER};
use shamir_connect::server::user_record::UserRecord;

use shamir_db::access::Actor;

use shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION;

use crate::connection::handshake::{
    audit_emit, checked_query_version, handshake_budget, prefix_8, HandshakeError,
};
use crate::connection::session::{auth_ok_hints::auth_ok_hints, dict::auth_ok_dictionaries};
use crate::connection::strict_decode::decode_strict;
use crate::connection::wire;
use crate::connection::ConnectionContext;
use crate::framer::Framer;
use crate::meta_port::TokenLogin;
use crate::version::query_version_range;

use super::request::{audit_evicted, drop_evicted, row_is_still_admitted, ConnectionSession};

fn now_unix_nanos(
    ctx: &ConnectionContext,
) -> Result<u64, shamir_connect::common::error::EnvironmentError> {
    ctx.meta.now_unix_nanos()
}

/// Failure-only diagnostics: debug level so an unauthenticated peer cannot
/// amplify the log; the test tracing ring captures debug.
fn note_pre_challenge_close(rule: &'static str) {
    tracing::debug!(rule, "connection closed before challenge");
}

/// A wrong password proof or activation MAC: register the failure and audit
/// it.
///
/// The per-pair exponential backoff (spec §5.2.5 NORMATIVE, NEW-2) is plumbed
/// out via `HandshakeError::BadProof` and folded into the negative-path
/// latency pad as `max(constant_time_floor, backoff_ms)` by
/// `handle_connection`.
///
/// No user-existence oracle: `register_failure` is keyed by
/// `(subnet, username_hash)`, and a real user with a wrong password and an
/// unknown user (verified against an internally-derived FakeBlob) both get
/// here.
fn reject_proof(
    ctx: &ConnectionContext,
    pair: PairKey,
    now_ns: u64,
    username: &str,
    subnet: Subnet,
) -> HandshakeError {
    let backoff_ms = match ctx.lockout.register_failure(pair, now_ns) {
        FailureOutcome::Backoff { delay_ms } => delay_ms,
        // Threshold crossed → pair is now locked out. Treat this final
        // response as the maximum backoff.
        FailureOutcome::LockedOut => BACKOFF_CAP_MS,
    };
    // Audit C3: see the comment on the `locked_out` arm in `run`.
    tracing::info!(user_hash = %hex::encode(pair.1), "auth_failed: bad proof");
    audit_emit(ctx, "auth_failed", username, subnet, None, "bad_proof");
    HandshakeError::BadProof { backoff_ms }
}

/// Run the full SCRAM-Argon2id handshake with the mandatory activation
/// exchange and session-family admission.
///
/// `first_frame` is the already-read and buffered first frame (auth_init
/// bytes), classified as `FirstFrameKind::Scram` by the dispatcher.
pub(crate) async fn run<F: Framer>(
    ctx: &ConnectionContext,
    framer: &mut F,
    first_frame: &[u8],
    write_scratch: &mut Vec<u8>,
    subnet: Subnet,
    exporter: [u8; 32],
) -> Result<ConnectionSession, HandshakeError> {
    // 1. Decode auth_init from the already-read first frame.
    //    HIGH-1: the frame was already bounded to MAX_PRE_AUTH_FRAME (4 KiB)
    //    by the caller — no second size check needed here.
    let init: wire::AuthInit = match decode_strict(first_frame) {
        Ok(v) => v,
        Err(_) => {
            note_pre_challenge_close("auth_init_decode");
            return Err(HandshakeError::Decode);
        }
    };
    // Version dispatch — fast reject on unsupported versions BEFORE any
    // Argon2id work or username lookup.
    if let Err(e) = crate::version::check_handshake_proto(init.version) {
        tracing::info!(
            requested = init.version,
            err = %e,
            "handshake rejected: unsupported protocol version",
        );
        note_pre_challenge_close("unsupported_version");
        return Err(HandshakeError::UnsupportedVersion);
    }
    if init.client_nonce.len() != 32 {
        note_pre_challenge_close("auth_init_nonce_length");
        return Err(HandshakeError::Decode);
    }
    let mut client_nonce = [0u8; 32];
    client_nonce.copy_from_slice(&init.client_nonce);
    let username = match NormalizedUsername::from_raw(&init.user) {
        Ok(u) => u,
        Err(_) => {
            note_pre_challenge_close("auth_init_username_decode");
            return Err(HandshakeError::Decode);
        }
    };
    let binding_mode = match BindingMode::from_u8(init.binding_mode) {
        Ok(b) => b,
        Err(_) => {
            note_pre_challenge_close("policy_binding_mode");
            return Err(HandshakeError::Policy);
        }
    };
    let snapshot = ctx.identity.snapshot_at(now_unix_nanos(ctx).map_err(|_| {
        note_pre_challenge_close("clock_unavailable");
        HandshakeError::BadProof { backoff_ms: 0 }
    })?);

    // 2. Lockout pre-check (silent reject — same wire as auth_failed).
    // RV-SERVER-17329FC9: `mut` — re-captured after the awaited proof read
    // (see the `ProofOutcome::Accepted` arm) so the bootstrap-TTL gate below
    // is evaluated at proof time, not at authentication-start time.
    let mut now_ns = now_unix_nanos(ctx).map_err(|_| {
        note_pre_challenge_close("clock_unavailable");
        HandshakeError::BadProof { backoff_ms: 0 }
    })?;
    let uhash = username_hash(&ctx.secrets.lockout_secret, username.as_bytes());
    let pair: PairKey = (subnet, uhash);
    if ctx.lockout.is_locked_out(pair, now_ns) {
        // Audit C3: log only the HMAC-derived `username_hash` on the general
        // `info` channel — the full plaintext identity goes ONLY to the
        // protected HMAC audit chain via the `audit_emit` call below.
        tracing::info!(user_hash = %hex::encode(uhash), "locked_out at auth_init");
        audit_emit(
            ctx,
            "auth_failed",
            username.as_str(),
            subnet,
            None,
            "locked_out",
        );
        note_pre_challenge_close("lockout");
        return Err(HandshakeError::LockedOut);
    }

    // 3. Construct ServerHandshake — runs pre-Argon2id binding_mode check.
    let kdf = ctx.kdf_override.unwrap_or(ctx.kdf_defaults);
    let user_dir = ctx.user_dir.clone();
    let username_for_lookup = username.clone();
    let lookup_user = move |u: &NormalizedUsername| -> Option<UserRecord> {
        // Always-equal-cost lookup: real-or-fake. The shamir-connect
        // `verify_proof` will internally derive a FakeBlob if we return
        // None.
        let _ = &username_for_lookup; // borrow used for clone above
        user_dir.lookup_by_name(u.as_str())
    };
    let auth_init_view = AuthInitView {
        user: username.clone(),
        client_nonce,
        binding_mode,
        version: init.version,
    };
    let listener_policy = shamir_connect::server::config::ListenerPolicy::new(ctx.binding_mode);
    let hs = match ServerHandshake::new(
        listener_policy,
        ctx.transport_kind,
        &ctx.secrets,
        auth_init_view,
        exporter,
        kdf,
        lookup_user,
    ) {
        Ok(h) => h,
        Err(_) => {
            note_pre_challenge_close("policy_handshake_init");
            return Err(HandshakeError::Policy);
        }
    };

    // RV-TRANSPORT-TCP-B5244FA2: the WHOLE post-challenge handshake —
    // challenge write, proof read, verify, bootstrap gate/rotation,
    // activation exchange, family admission, grant write — runs under ONE
    // spec §8 budget derived from the EFFECTIVE challenge KDF. On elapse the
    // inner future is dropped (releasing the framer borrow) and the caller's
    // error path closes the connection.
    let budget = handshake_budget(hs.effective_kdf_params().time);
    tokio::time::timeout(budget, async {
        let ch = hs.challenge_signed(&snapshot).map_err(|_| {
            note_pre_challenge_close("challenge_build");
            HandshakeError::Io
        })?;
        // Values needed later to rebuild the canonical auth_message for the
        // activation transcript (the challenge view itself is consumed by
        // the wire encode below).
        let challenge_salt = ch.salt;
        let challenge_server_nonce = ch.server_nonce;
        let challenge_kdf = ch.kdf_params;
        let bytes = rmp_serde::to_vec(&wire::ChallengeV2 {
            salt: ch.salt.to_vec(),
            memory_kb: ch.kdf_params.memory_kb,
            time: ch.kdf_params.time,
            parallelism: ch.kdf_params.parallelism,
            argon2_version: ch.kdf_params.argon2_version,
            server_nonce: ch.server_nonce.to_vec(),
            server_pub_key: ch
                .server_pub_key
                .ok_or_else(|| {
                    note_pre_challenge_close("challenge_build");
                    HandshakeError::Io
                })?
                .to_vec(),
            challenge_sig: ch
                .challenge_sig
                .ok_or_else(|| {
                    note_pre_challenge_close("challenge_build");
                    HandshakeError::Io
                })?
                .to_vec(),
            challenge_rotation: ch
                .challenge_rotation
                .map(|payload| {
                    shamir_connect::common::wire::ChallengeRotationWire {
                        previous_pub: payload.previous_pub.to_vec(),
                        transition_until_ns: payload.transition_until_ns,
                        rotation_proof: payload.rotation_proof.to_vec(),
                    }
                    .encode()
                    .expect("validated challenge rotation payload")
                })
                .unwrap_or_default(),
        })
        .map_err(|_| {
            note_pre_challenge_close("challenge_encode");
            HandshakeError::Decode
        })?;
        if framer
            .write_frame_into(&bytes, write_scratch)
            .await
            .is_err()
        {
            note_pre_challenge_close("challenge_write");
            return Err(HandshakeError::Io);
        }

        // 5. Read client_proof (Argon2id ran on the client side, ~2s).
        //    Still pre-auth → `MAX_PRE_AUTH_FRAME` ceiling (HIGH-1). Real
        //    proof bytes are ~40; the 16 MiB post-auth ceiling MUST NOT be
        //    reachable before the proof is verified.
        let mut proof_frame_buf = Vec::new();
        if let Err(error) = framer
            .read_frame_into(MAX_PRE_AUTH_FRAME, &mut proof_frame_buf)
            .await
        {
            return Err(HandshakeError::Framer(error));
        }
        let proof_msg: wire::ClientProof = match decode_strict(&proof_frame_buf) {
            Ok(v) => v,
            Err(_) => return Err(HandshakeError::Decode),
        };
        if proof_msg.client_proof.len() != 32 {
            return Err(HandshakeError::Decode);
        }
        let mut proof = [0u8; 32];
        proof.copy_from_slice(&proof_msg.client_proof);

        let outcome = match hs.verify_proof(&proof, &snapshot, SESSION_MAX_AGE_NS) {
            Ok(o) => o,
            // Internal verify error (crypto failure, not an attacker's wrong
            // guess) — surface as a generic auth failure with no per-pair
            // backoff (we did not `register_failure`), so the floor pad applies.
            Err(_) => return Err(HandshakeError::BadProof { backoff_ms: 0 }),
        };

        let auth_ok: AuthOkView = match outcome {
            ProofOutcome::Accepted(ok) => {
                // RV-SERVER-17329FC9: the proof read above awaited an untrusted,
                // potentially unbounded client delay (Argon2id alone is ~2s).
                // Re-capture the clock HERE so the bootstrap-token TTL decision
                // (and everything downstream: lockout registration, activation
                // TTLs, session grant) is judged at proof time, not at the
                // stale authentication-start timestamp.
                now_ns =
                    now_unix_nanos(ctx).map_err(|_| HandshakeError::BadProof { backoff_ms: 0 })?;
                *ok
            }
            ProofOutcome::Rejected => {
                return Err(reject_proof(ctx, pair, now_ns, username.as_str(), subnet));
            }
        };

        // F-25 (#818, P0) + F-38 (#846, P0): fail-closed bootstrap TTL check.
        // The rotation block below is best-effort/non-fatal by design (F-3) so
        // an outstanding bootstrap token whose TTL has already expired must be
        // rejected HERE, before any session is granted. F-38: this read is
        // fail-CLOSED on a metadata read/decode error — `read_bootstrap_token_state`
        // reads the row ONCE and propagates the error; we treat BOTH the
        // "outstanding-and-expired-for-this-user" `Ok` arm AND any `Err` arm as
        // a reject, using the SAME client-facing failure shape as a
        // wrong-proof rejection (`HandshakeError::BadProof`, same
        // `register_failure`/`audit_emit` pattern as the `ProofOutcome::Rejected`
        // arm above) so this is indistinguishable from a bad password to an
        // outside observer. Must run BEFORE `reset_on_success` — a login that's
        // about to be rejected must not reset the pair's lockout counter.
        // A login by the bootstrap token marks its session: that session alone
        // may choose the account's first password.
        let mut by_token = false;
        let password_chosen =
            || matches!(ctx.user_dir.password_chosen(username.as_str()), Ok(true));
        match ctx
            .meta
            .read_bootstrap_token_state(now_ns)
            .map(|state| state.token_login(username.as_str(), password_chosen))
        {
            Ok(TokenLogin::Expired) => {
                let backoff_ms = match ctx.lockout.register_failure(pair, now_ns) {
                    FailureOutcome::Backoff { delay_ms } => delay_ms,
                    FailureOutcome::LockedOut => BACKOFF_CAP_MS,
                };
                tracing::info!(
                    user_hash = %hex::encode(uhash),
                    "auth_failed: bootstrap token expired"
                );
                audit_emit(
                    ctx,
                    "auth_failed",
                    username.as_str(),
                    subnet,
                    None,
                    "bootstrap_token_expired",
                );
                return Err(HandshakeError::BadProof { backoff_ms });
            }
            Ok(TokenLogin::Yes) => by_token = true,
            Ok(TokenLogin::No) => {}
            Err(e) => {
                // F-38 FAIL-CLOSED: a metadata read error after a valid
                // password proof must reject the login, never grant it.
                tracing::warn!(
                    ?e,
                    user_hash = %hex::encode(uhash),
                    "auth_failed: bootstrap metadata read error -- failing closed"
                );
                let backoff_ms = match ctx.lockout.register_failure(pair, now_ns) {
                    FailureOutcome::Backoff { delay_ms } => delay_ms,
                    FailureOutcome::LockedOut => BACKOFF_CAP_MS,
                };
                audit_emit(
                    ctx,
                    "auth_failed",
                    username.as_str(),
                    subnet,
                    None,
                    "bootstrap_meta_read_error",
                );
                return Err(HandshakeError::BadProof { backoff_ms });
            }
        }

        // Directory lookup and authorization actor (captured BEFORE
        // `user_state.roles` is moved into `SessionPermissions::new`).
        let user_id = ctx
            .user_dir
            .user_id(username.as_str())
            .ok_or(HandshakeError::UnknownUser)?;
        let user_state = ctx
            .user_dir
            .state_by_user_id(&user_id)
            .ok_or(HandshakeError::UnknownUser)?;
        let is_superuser = user_state.superuser;
        let id = shamir_types::access::principal64(user_id);
        let actor = if is_superuser {
            Actor::Admin(id)
        } else {
            Actor::User(id)
        };

        // Rebuild the canonical auth_message from the issued challenge values,
        // then recover the verified SCRAM client key from the proof — the
        // activation holder key is derived from it, so it must never be taken
        // from the wire `auth_ok` view.
        let auth_message = AuthMessage::build(AuthMessageInputs {
            username: &username,
            client_nonce: &client_nonce,
            server_nonce: &challenge_server_nonce,
            salt: &challenge_salt,
            kdf_params: challenge_kdf,
            transport_kind: ctx.transport_kind,
            binding_mode,
            tls_exporter_or_zeros: &exporter,
            supported_version: ProtocolVersion(2),
        })
        .map_err(|_| HandshakeError::Io)?;
        let user_record = ctx
            .user_dir
            .lookup_by_name(username.as_str())
            .ok_or(HandshakeError::UnknownUser)?;
        let client_key =
            verify_client_proof_recover_key(&proof, &user_record.stored_key, &auth_message)
                .ok_or(HandshakeError::BadProof { backoff_ms: 0 })?;
        // The identity signature in auth_ok covers its session id, so the
        // activation must use that same (fresh, random) id.
        let activation_identity = SessionIdentity::from_bytes(auth_ok.session_id);

        // Auth_ok wire emission (11-slot frame, always fully present).
        // Resumption tickets are no longer issued on this path.
        let (rotation_hint, kdf_hint) = auth_ok_hints(&hs, &auth_ok, &snapshot, kdf);
        let bytes = match rmp_serde::to_vec(&wire::AuthOk {
            server_signature: auth_ok.server_signature.to_vec(),
            server_pub_key: auth_ok.server_pub_key.to_vec(),
            identity_sig: auth_ok.identity_sig.to_vec(),
            session_id: activation_identity.as_bytes().to_vec(),
            expires_at_ns: auth_ok.expires_at_ns,
            resumption_ticket: Vec::new(),
            resumption_expires_at_ns: 0,
            server_query_version: checked_query_version(CURRENT_QUERY_LANG_VERSION)
                .map_err(|_| HandshakeError::Io)?,
            rotation_in_progress: rotation_hint.map(|payload| (&payload).into()),
            kdf_upgrade_required: kdf_hint,
            // Clients read this frame under the 4 KiB pre-auth ceiling: the
            // dictionaries travel in the activation grant.
            dictionaries: Vec::new(),
        }) {
            Ok(b) => b,
            Err(_) => return Err(HandshakeError::Io),
        };
        if framer
            .write_frame_into(&bytes, write_scratch)
            .await
            .is_err()
        {
            return Err(HandshakeError::Io);
        }

        // Mandatory activation exchange (before any session admission): the
        // client must prove possession of a holder key derived from the
        // recovered SCRAM client key and the auth_message transcript.
        let profile = super::request::binding_profile(ctx, exporter);
        let mut activation = ActivationServer::new();
        let binding = ActivationBinding {
            session_identity: &activation_identity,
            audience: ctx.session.audience.as_str(),
            origin: ctx.session.origin.as_deref(),
            profile: &profile,
        };
        let activation_challenge = activation
            .begin(&client_key, auth_message.as_bytes(), &binding, now_ns)
            .map_err(|_| HandshakeError::BadProof { backoff_ms: 0 })?;
        let frame = ActivationChallengeFrame {
            challenge: activation_challenge,
            session_identity: activation_identity,
        };
        let bytes = frame.encode().map_err(|_| HandshakeError::Io)?;
        framer
            .write_frame_into(&bytes, write_scratch)
            .await
            .map_err(|_| HandshakeError::Io)?;
        let mut confirm_buf = Vec::new();
        framer
            .read_frame_into(MAX_PRE_AUTH_FRAME, &mut confirm_buf)
            .await
            .map_err(HandshakeError::Framer)?;
        let confirm =
            ActivationConfirmFrame::decode(&confirm_buf).map_err(|_| HandshakeError::Decode)?;
        // Expiry is judged by the clock at the answer; `now_ns` stays the
        // login time, so a credential change meanwhile still ends the session.
        let answered_ns =
            now_unix_nanos(ctx).map_err(|_| HandshakeError::BadProof { backoff_ms: 0 })?;
        let holder = activation
            .confirm(&confirm.challenge, &confirm.mac, answered_ns)
            .map_err(|_| reject_proof(ctx, pair, answered_ns, username.as_str(), subnet))?;

        let dictionaries = auth_ok_dictionaries(ctx, &actor).await;

        // Open the session family (password family => empty credential_id).
        let credential_epoch = user_state.credential_epoch;
        let permissions = SessionPermissions::new(
            user_state.superuser,
            user_state.replicator,
            user_state.roles,
        );
        let new_family = NewFamily {
            user_id,
            credential_id: String::new(),
            credential_epoch,
            audience: ctx.session.audience.clone(),
            origin: ctx.session.origin.clone(),
            binding: profile.clone(),
            holder,
        };
        let opened = ctx
            .session
            .family_store
            .open_family(new_family, now_ns)
            .map_err(|_| HandshakeError::Admission)?;
        let family_snapshot = ctx
            .session
            .family_store
            .snapshot_for_handle(&opened.handle)
            .ok_or(HandshakeError::Admission)?;

        // Admit the legacy session into the store, keyed by the family internal
        // identity, under the per-user cap (spec §7.4).
        let mut session = Session::new(
            user_id,
            username.as_str().to_string(),
            permissions,
            ctx.transport_kind,
            binding_mode,
            exporter,
            now_ns,
        );
        if by_token {
            session = session.with_bootstrap_verifier(user_record.clone());
        }
        let evicted = match ctx.session_store.admit(
            *opened.internal_identity.as_bytes(),
            session,
            now_ns,
            MAX_SESSIONS_PER_USER,
        ) {
            Admission::Admitted { evicted, .. } => drop_evicted(ctx, &opened.evicted, &evicted),
            Admission::Rejected(reason) => {
                // Spec §7.4: every existing session active within 60 s (or
                // sid conflict) => reject. Roll the family back; internal
                // audit reason only; no `auth_success`. NOT a
                // wrong-password event: no `register_failure`, no reset.
                drop_evicted(ctx, &opened.evicted, &[]);
                ctx.session
                    .family_store
                    .revoke_family(&opened.internal_identity);
                let reason_str = match reason {
                    AdmitReject::AllActive => "max_sessions",
                    AdmitReject::SidConflict => "sid_conflict",
                };
                tracing::info!(user_hash = %hex::encode(uhash), "auth_failed: admission rejected");
                audit_emit(
                    ctx,
                    "auth_failed",
                    username.as_str(),
                    subnet,
                    Some(&prefix_8(opened.internal_identity.as_bytes())),
                    reason_str,
                );
                return Err(HandshakeError::Admission);
            }
        };
        if !row_is_still_admitted(ctx, &opened.handle, &opened.internal_identity) {
            return Err(HandshakeError::Admission);
        }

        // Success-only effects start HERE — behind admission — so a rejected
        // login neither resets the lockout counter nor consumes bootstrap
        // credentials.

        // Reset lockout on success per spec §5.2.5 NORMATIVE.
        ctx.lockout.reset_on_success(pair);

        // RI-9 / CR-A6: consume the bootstrap token on the first successful
        // login for the username it was issued to, AND rotate the account's
        // SCRAM credential to a fresh random value nobody knows. Best-effort
        // and non-fatal throughout — a failure here must NEVER abort an
        // otherwise-successful login. F-3: ordering is rotate-FIRST →
        // consume-on-success → delete-file-last.
        if ctx.meta.bootstrap_token_active()
            && ctx.meta.bootstrap_username().as_deref() == Some(username.as_str())
        {
            match ctx
                .meta
                .rotate_bootstrap_credential_to_random(
                    &ctx.user_dir,
                    username.as_str(),
                    kdf,
                    now_ns,
                )
                .await
            {
                Ok(()) => {
                    // Read the token file path BEFORE `consume_bootstrap_token()`
                    // clears the row.
                    let token_path = ctx.meta.bootstrap_token_path();
                    if let Err(e) = ctx.meta.consume_bootstrap_token() {
                        tracing::warn!(?e, "bootstrap: failed to consume token record on login");
                    }
                    if let Some(path) = token_path {
                        if let Err(e) = std::fs::remove_file(&path) {
                            if e.kind() != std::io::ErrorKind::NotFound {
                                tracing::warn!(
                                    ?path,
                                    ?e,
                                    "bootstrap: failed to delete token file on login"
                                );
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        ?e,
                        "bootstrap: failed to rotate SCRAM credential on login \
                     -- token left active for retry"
                    );
                }
            }
        }

        // Eviction audits from the capped admission (idle LRU, spec §7.4).
        audit_evicted(ctx, subnet, username.as_str(), &evicted);
        audit_emit(
            ctx,
            "auth_success",
            username.as_str(),
            subnet,
            Some(&prefix_8(opened.internal_identity.as_bytes())),
            "ok",
        );

        // Session grant carried inside the activation-grant frame.
        let (query_version_min, query_version_max) = query_version_range();
        let grant = SessionGrant {
            internal_identity: opened.internal_identity,
            handle: opened.handle,
            generation: opened.generation,
            generation_nonce: opened.generation_nonce,
            connection_nonce: family_snapshot.connection_nonce,
            expires_at_ns: family_snapshot
                .created_at_ns
                .saturating_add(SESSION_ABSOLUTE_TTL_NS),
            server_query_version: query_version_max,
            server_min_query_version: Some(query_version_min),
            dictionaries,
        };
        let bytes = ActivationGrantFrame { session: grant }
            .encode()
            .map_err(|_| HandshakeError::Io)?;
        framer
            .write_frame_into(&bytes, write_scratch)
            .await
            .map_err(|_| HandshakeError::Io)?;

        Ok(ConnectionSession {
            handle: opened.handle,
            connection_nonce: *family_snapshot.connection_nonce.as_bytes(),
        })
    })
    .await
    .unwrap_or_else(|_elapsed| {
        tracing::info!(
            budget_ms = budget.as_millis() as u64,
            "handshake budget exceeded (slow-loris post-challenge)",
        );
        Err(HandshakeError::Io)
    })
}

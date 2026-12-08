//! Hostile peer tests for the actual `run_scram` exchange over an
//! in-memory duplex. The peer is a REAL emulated SCRAM server: it reads
//! the client's `auth_init`, derives every nonce-dependent value
//! (challenge view, auth message, proof verification) from that init,
//! verifies the client proof with the server-side
//! `shamir_connect::server` producer API and answers with a typed
//! `WireAuthOk` — then hostile cases corrupt one step at a time.
//! Oracles: an accepted control session, or an exact typed
//! `ClientError` variant (+ exact context); a rejected proof never
//! yields a session.

use std::sync::mpsc;
use std::time::Duration;

use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::{
    AuthInitView, AuthOkView, ListenerPolicy, ProofOutcome, ServerHandshake, ServerSecrets,
    UserRecord,
};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::client::handshake::wire::{WireAuthInit, WireAuthOk, WireChallenge, WireClientProof};
use crate::client::handshake::{run_scram, ScramOutcome, ScramRequest};
use crate::client::transport::ChannelBinding;
use crate::error::ClientError;

const PASSWORD: &[u8] = b"correct horse battery staple";
const SALT: [u8; 16] = [5; 16];
const KDF: KdfParams = KdfParams {
    memory_kb: 19_456,
    time: 2,
    parallelism: 1,
    argon2_version: 0x13,
};
const SESSION_MAX_AGE_NS: u64 = 60_000_000_000;
const SERVER_QUERY_VERSION: u8 = 2;
const EXPORTER: [u8; 32] = [0x5A; 32];
const BOUND: Duration = Duration::from_secs(60);

/// One hostile finish step after a fully valid proof exchange.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Finish {
    /// Send the server's genuine typed auth_ok (accepted control).
    Accept,
    /// Tamper one byte of `identity_sig` before sending.
    CorruptIdentitySig,
    /// Emulate the real server on a rejected proof: close silently.
    CloseAfterProof,
}

/// What the emulated server does to the challenge frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChallengeTweak {
    None,
    ShortSalt,
    ShortServerNonce,
    AbsurdKdf,
}

async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> Option<Vec<u8>> {
    shamir_transport_tcp::framing::read_frame(reader, 64 * 1024)
        .await
        .ok()
}

async fn write_frame(writer: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> bool {
    shamir_transport_tcp::framing::write_frame(writer, bytes)
        .await
        .is_ok()
}

fn auth_ok_wire(auth_ok: &AuthOkView) -> WireAuthOk {
    WireAuthOk {
        server_signature: auth_ok.server_signature.to_vec(),
        server_pub_key: auth_ok.server_pub_key.to_vec(),
        identity_sig: auth_ok.identity_sig.to_vec(),
        session_id: auth_ok.session_id.to_vec(),
        expires_at_ns: auth_ok.expires_at_ns,
        resumption_ticket: Vec::new(),
        resumption_expires_at_ns: 0,
        server_query_version: SERVER_QUERY_VERSION,
        rotation_in_progress: None,
        kdf_upgrade_required: None,
    }
}

/// Emulated SCRAM server. Returns the issued session id when the
/// exchange completed with an ACCEPTED proof; `None` otherwise. All
/// peer-side failures are soft (return, never panic).
async fn hostile_server<R, W>(
    mut r: R,
    mut w: W,
    tweak: ChallengeTweak,
    finish: Finish,
    issued: mpsc::Sender<[u8; 32]>,
) -> Option<[u8; 32]>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let init_bytes = read_frame(&mut r).await?;
    let Ok(init) = rmp_serde::from_slice::<WireAuthInit>(&init_bytes) else {
        return None;
    };
    assert_eq!(init.binding_mode, BindingMode::TlsExporter as u8);
    assert_eq!(init.version, ProtocolVersion::V1.as_u8());
    let Ok(username) = NormalizedUsername::from_raw(&init.user) else {
        return None;
    };
    let Ok(client_nonce) = <[u8; 32]>::try_from(init.client_nonce.as_slice()) else {
        return None;
    };
    // Server record derived from the SAME password the client uses.
    let Ok(keys) = DerivedKeys::derive(PASSWORD, &SALT, &KDF) else {
        return None;
    };
    let record = UserRecord {
        salt: SALT,
        stored_key: keys.stored_key,
        server_key: keys.server_key,
        kdf_params: KDF,
        tickets_invalid_before_ns: 0,
    };
    let secrets = ServerSecrets {
        server_secret: [1; 32],
        lockout_secret: [2; 32],
    };
    let Ok(handshake) = ServerHandshake::new(
        ListenerPolicy::new(BindingMode::TlsExporter),
        TransportKind::Tcp,
        &secrets,
        AuthInitView {
            user: username,
            client_nonce,
            binding_mode: BindingMode::TlsExporter,
            version: init.version,
        },
        EXPORTER,
        KDF,
        |_| Some(record),
    ) else {
        return None;
    };
    // Nonce-dependent values come from the handshake state itself.
    let challenge = handshake.challenge();
    let mut challenge_wire = WireChallenge {
        salt: challenge.salt.to_vec(),
        memory_kb: challenge.kdf_params.memory_kb,
        time: challenge.kdf_params.time,
        parallelism: challenge.kdf_params.parallelism,
        argon2_version: challenge.kdf_params.argon2_version,
        server_nonce: challenge.server_nonce.to_vec(),
    };
    match tweak {
        ChallengeTweak::None => {}
        ChallengeTweak::ShortSalt => {
            challenge_wire.salt.truncate(3);
        }
        ChallengeTweak::ShortServerNonce => {
            challenge_wire.server_nonce.truncate(3);
        }
        ChallengeTweak::AbsurdKdf => {
            challenge_wire.memory_kb = u32::MAX;
        }
    }
    if !write_frame(
        &mut w,
        &rmp_serde::to_vec(&challenge_wire).expect("challenge"),
    )
    .await
    {
        return None;
    }
    if tweak != ChallengeTweak::None {
        // Hostile challenge: the client rejects it without ever sending a
        // proof. Return immediately (dropping both server halves) instead
        // of blocking on `read_frame` — otherwise the `join!` below could
        // never finish. The half-open write half makes the client's next
        // read see EOF, exactly like a real server that closes.
        return None;
    }
    // Auth-message correctness (nonce binding, channel binding, proof) is
    // verified server-side by `verify_proof` below; the peer derives no
    // separate auth message.
    let proof_bytes = read_frame(&mut r).await?;
    let Ok(wire_proof) = rmp_serde::from_slice::<WireClientProof>(&proof_bytes) else {
        return None;
    };
    let Ok(proof) = <[u8; 32]>::try_from(wire_proof.client_proof.as_slice()) else {
        return None;
    };
    let Ok(outcome) = handshake.verify_proof(
        &proof,
        &Ed25519Keypair::from_seed(&[9; 32]),
        SESSION_MAX_AGE_NS,
    ) else {
        return None;
    };
    match (outcome, finish) {
        (ProofOutcome::Accepted(auth_ok), Finish::Accept) => {
            let typed = auth_ok_wire(&auth_ok);
            if !write_frame(&mut w, &rmp_serde::to_vec(&typed).expect("auth_ok")).await {
                return None;
            }
            let _ = issued.send(auth_ok.session_id);
            Some(auth_ok.session_id)
        }
        (ProofOutcome::Accepted(mut auth_ok), Finish::CorruptIdentitySig) => {
            auth_ok.identity_sig[0] ^= 0xff;
            let typed = auth_ok_wire(&auth_ok);
            let _ = write_frame(&mut w, &rmp_serde::to_vec(&typed).expect("auth_ok")).await;
            None
        }
        // Rejected proof (or an explicitly hostile finish): the real
        // server stays silent and closes — a typed close, no session.
        (ProofOutcome::Rejected, _) | (_, Finish::CloseAfterProof) => None,
    }
}

/// Drives one duplex pair; returns the client outcome and the channel
/// the server reports its ISSUED session id through. Both halves run
/// under the same bounded `join!`: every hostile mode terminates both
/// sides deterministically (the client drops its duplex ends on
/// failure, the server sees EOF and returns), so no spawn/abort
/// bookkeeping is needed.
async fn exchange(
    tweak: ChallengeTweak,
    finish: Finish,
) -> (Result<ScramOutcome, ClientError>, mpsc::Receiver<[u8; 32]>) {
    let (client_end, server_end) = tokio::io::duplex(64 * 1024);
    let (mut client_r, mut client_w) = tokio::io::split(client_end);
    let (server_r, server_w) = tokio::io::split(server_end);
    let (issued_tx, issued_rx) = mpsc::channel();
    let server = hostile_server(server_r, server_w, tweak, finish, issued_tx);
    let client = async {
        run_scram(
            &mut client_r,
            &mut client_w,
            ScramRequest {
                username: NormalizedUsername::from_raw("scram-hostile").expect("valid username"),
                binding: ChannelBinding::tcp_tls_exporter(EXPORTER),
                trusted_pin: None,
                accept_new_host: true,
                password: PASSWORD,
                phase: None,
            },
        )
        .await
    };
    // `join!` yields the futures' outputs in order: (server, client) =
    // (Option<[u8; 32]>, Result<ScramOutcome, ClientError>). Take the
    // CLIENT's Result, never the server's Option.
    let (_, result) = tokio::time::timeout(BOUND, async { tokio::join!(server, client) })
        .await
        .expect("bounded exchange must resolve, not hang");
    (result, issued_rx)
}

#[tokio::test]
async fn valid_exchange_yields_the_server_issued_session() {
    let (result, issued) = exchange(ChallengeTweak::None, Finish::Accept).await;
    let outcome = result.expect("valid SCRAM exchange must succeed");
    let server_session = issued
        .recv_timeout(Duration::from_secs(5))
        .expect("accepted server must report its issued session id");
    assert_eq!(
        outcome.verified.success.session_id, server_session,
        "client session id must equal the server-issued one"
    );
    assert_eq!(outcome.server_query_version, SERVER_QUERY_VERSION);
    assert!(!outcome.kdf_upgrade_required);
}

#[tokio::test]
async fn short_salt_is_typed_protocol_refusal() {
    let (result, _issued) = exchange(ChallengeTweak::ShortSalt, Finish::CloseAfterProof).await;
    let err = match result {
        Err(err) => err,
        Ok(_) => panic!("short salt must refuse"),
    };
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(message, "salt size 3", "exact diagnostic");
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

#[tokio::test]
async fn short_server_nonce_is_typed_protocol_refusal() {
    let (result, _issued) =
        exchange(ChallengeTweak::ShortServerNonce, Finish::CloseAfterProof).await;
    let err = match result {
        Err(err) => err,
        Ok(_) => panic!("short server nonce must refuse"),
    };
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(message, "server_nonce size 3", "exact diagnostic");
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

#[tokio::test]
async fn absurd_kdf_budget_is_typed_handshake_refusal() {
    let (result, _issued) = exchange(ChallengeTweak::AbsurdKdf, Finish::CloseAfterProof).await;
    let err = match result {
        Err(err) => err,
        Ok(_) => panic!("absurd KDF params must refuse"),
    };
    assert!(
        matches!(err, ClientError::Handshake { .. }),
        "expected Handshake, got {err}"
    );
}

#[tokio::test]
async fn silent_close_after_proof_is_typed_transport_and_leaves_no_session() {
    let (result, issued) = exchange(ChallengeTweak::None, Finish::CloseAfterProof).await;
    let err = match result {
        Err(err) => err,
        Ok(_) => panic!("a silently closed handshake must refuse"),
    };
    match err {
        ClientError::Transport { context, .. } => {
            assert_eq!(context, "read auth_ok", "exact wire phase");
        }
        other => panic!("expected Transport at read auth_ok, got {other}"),
    }
    assert!(
        issued.recv_timeout(Duration::from_secs(1)).is_err(),
        "a refused handshake must never issue a session"
    );
}

#[tokio::test]
async fn corrupted_identity_signature_is_typed_handshake_refusal() {
    let (result, issued) = exchange(ChallengeTweak::None, Finish::CorruptIdentitySig).await;
    let err = match result {
        Err(err) => err,
        Ok(_) => panic!("a tampered identity signature must refuse"),
    };
    assert!(
        matches!(err, ClientError::Handshake { .. }),
        "expected Handshake, got {err}"
    );
    assert!(
        issued.recv_timeout(Duration::from_secs(1)).is_err(),
        "a refused auth_ok must never issue a session"
    );
}

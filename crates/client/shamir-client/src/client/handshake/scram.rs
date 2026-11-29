use std::sync::atomic::{AtomicU8, Ordering};

use tokio::io::{AsyncRead, AsyncWrite};
use zeroize::Zeroizing;

use shamir_connect::client::handshake::{HandshakeBuilder, ServerChallenge, ServerChallengeV2};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::ProtocolVersion;
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::common::wire::ChallengeRotationWire;

use shamir_transport_tcp::framing::{read_frame, write_frame};

use super::auth_ok::{verify_auth_ok, VerifiedAuthOk};
use super::wire::{decode_auth_ok_envelope, WireAuthInit, WireChallenge, WireClientProof};
use crate::client::transport::ChannelBinding;
use crate::error::ClientError;

pub(in crate::client) const PHASE_SCRAM: u8 = 3;
pub(in crate::client) const PHASE_KDF: u8 = 4;

pub(crate) struct ScramRequest<'a> {
    pub(crate) username: NormalizedUsername,
    pub(crate) binding: ChannelBinding,
    pub(crate) trusted_pin: Option<[u8; 32]>,
    pub(crate) protocol_version: ProtocolVersion,
    pub(crate) accept_new_host: bool,
    pub(crate) password: &'a [u8],
    pub(crate) phase: Option<&'a AtomicU8>,
}

pub(crate) struct ScramOutcome {
    pub(crate) verified: VerifiedAuthOk,
    pub(crate) server_query_version: u8,
    pub(crate) kdf_upgrade_required: bool,
}

fn decode_challenge_v2(bytes: &[u8]) -> Result<WireChallenge, ClientError> {
    fn take<'a>(bytes: &'a [u8], pos: &mut usize, n: usize) -> Option<&'a [u8]> {
        let end = pos.checked_add(n)?;
        let value = bytes.get(*pos..end)?;
        *pos = end;
        Some(value)
    }
    fn byte(bytes: &[u8], pos: &mut usize) -> Option<u8> {
        let value = *bytes.get(*pos)?;
        *pos += 1;
        Some(value)
    }
    fn bin(bytes: &[u8], pos: &mut usize, expected: usize) -> Option<Vec<u8>> {
        let marker = byte(bytes, pos)?;
        let len = match marker {
            0xc4 => usize::from(byte(bytes, pos)?),
            0xc5 => usize::from(u16::from_be_bytes(take(bytes, pos, 2)?.try_into().ok()?)),
            0xc6 => {
                usize::try_from(u32::from_be_bytes(take(bytes, pos, 4)?.try_into().ok()?)).ok()?
            }
            _ => return None,
        };
        if len != expected {
            return None;
        }
        Some(take(bytes, pos, len)?.to_vec())
    }
    fn bin_any(bytes: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
        let marker = byte(bytes, pos)?;
        let len = match marker {
            0xc4 => usize::from(byte(bytes, pos)?),
            0xc5 => usize::from(u16::from_be_bytes(take(bytes, pos, 2)?.try_into().ok()?)),
            0xc6 => {
                usize::try_from(u32::from_be_bytes(take(bytes, pos, 4)?.try_into().ok()?)).ok()?
            }
            _ => return None,
        };
        Some(take(bytes, pos, len)?.to_vec())
    }
    fn uint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
        match byte(bytes, pos)? {
            n @ 0x00..=0x7f => Some(u64::from(n)),
            0xcc => Some(u64::from(byte(bytes, pos)?)),
            0xcd => Some(u64::from(u16::from_be_bytes(
                take(bytes, pos, 2)?.try_into().ok()?,
            ))),
            0xce => Some(u64::from(u32::from_be_bytes(
                take(bytes, pos, 4)?.try_into().ok()?,
            ))),
            0xcf => Some(u64::from_be_bytes(take(bytes, pos, 8)?.try_into().ok()?)),
            _ => None,
        }
    }
    let invalid = || {
        ClientError::handshake_with(
            "invalid challenge layout",
            shamir_connect::Error::ChallengeLayout,
        )
    };
    let mut pos = 0;
    let marker = byte(bytes, &mut pos).ok_or_else(invalid)?;
    let count = match marker {
        0x90..=0x9f => usize::from(marker & 0x0f),
        0xdc => usize::from(u16::from_be_bytes(
            take(bytes, &mut pos, 2)
                .ok_or_else(invalid)?
                .try_into()
                .map_err(|_| invalid())?,
        )),
        0xdd => usize::try_from(u32::from_be_bytes(
            take(bytes, &mut pos, 4)
                .ok_or_else(invalid)?
                .try_into()
                .map_err(|_| invalid())?,
        ))
        .map_err(|_| invalid())?,
        _ => return Err(invalid()),
    };
    if count != 9 {
        return Err(invalid());
    }
    let salt = bin(bytes, &mut pos, 16).ok_or_else(invalid)?;
    let memory_kb =
        u32::try_from(uint(bytes, &mut pos).ok_or_else(invalid)?).map_err(|_| invalid())?;
    let time = u32::try_from(uint(bytes, &mut pos).ok_or_else(invalid)?).map_err(|_| invalid())?;
    let parallelism =
        u32::try_from(uint(bytes, &mut pos).ok_or_else(invalid)?).map_err(|_| invalid())?;
    let argon2_version =
        u8::try_from(uint(bytes, &mut pos).ok_or_else(invalid)?).map_err(|_| invalid())?;
    let server_nonce = bin(bytes, &mut pos, 32).ok_or_else(invalid)?;
    let server_pub_key = bin(bytes, &mut pos, 32).ok_or_else(invalid)?;
    let challenge_sig = bin(bytes, &mut pos, 64).ok_or_else(invalid)?;
    let challenge_rotation = bin_any(bytes, &mut pos).ok_or_else(invalid)?;
    if pos != bytes.len() {
        return Err(invalid());
    }
    Ok(WireChallenge {
        salt,
        memory_kb,
        time,
        parallelism,
        argon2_version,
        server_nonce,
        server_pub_key,
        challenge_sig,
        challenge_rotation,
    })
}
fn mark_phase(phase: Option<&AtomicU8>, value: u8) {
    if let Some(phase) = phase {
        phase.store(value, Ordering::Relaxed);
    }
}

/// The single client-side SCRAM exchange shared by TCP+TLS and IPC.
pub(crate) async fn run_scram<R, W>(
    r: &mut R,
    w: &mut W,
    req: ScramRequest<'_>,
) -> Result<ScramOutcome, ClientError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    mark_phase(req.phase, PHASE_SCRAM);
    let mut hb = HandshakeBuilder::new(req.username, req.binding.transport, req.binding.mode)
        .tls_exporter(req.binding.exporter);
    hb = match req.trusted_pin {
        Some(pin) => hb.pinned_hash(pin),
        None => hb.accept_new_host(req.accept_new_host),
    };
    let mut hs = hb
        .build()
        .map_err(|e| ClientError::handshake_with(e.to_string(), e))?;

    let version = req.protocol_version;
    if version != ProtocolVersion::V1 && version != ProtocolVersion(2) {
        return Err(ClientError::handshake_with(
            "unsupported client handshake version",
            shamir_connect::Error::UnsupportedVersion,
        ));
    }
    let init = hs.auth_init_version(version);
    let init_wire = WireAuthInit {
        user: init.user,
        client_nonce: init.client_nonce.to_vec(),
        binding_mode: init.binding_mode,
        version: init.version,
    };
    write_frame(&mut *w, &rmp_serde::to_vec(&init_wire)?)
        .await
        .map_err(|e| ClientError::transport("send auth_init", e))?;

    // Step 2: challenge
    let ch_bytes = read_frame(&mut *r, MAX_PRE_AUTH_FRAME)
        .await
        .map_err(|error| match &error {
            shamir_transport_tcp::framing::FrameError::PeerEof
            | shamir_transport_tcp::framing::FrameError::PeerClose => ClientError::handshake_with(
                "server closed before challenge",
                shamir_connect::Error::HandshakeVersionMismatch,
            ),
            _ => ClientError::transport("read challenge", error),
        })?;
    let ch_wire = if version == ProtocolVersion(2) {
        decode_challenge_v2(&ch_bytes)?
    } else {
        let legacy: WireChallenge = rmp_serde::from_slice(&ch_bytes).map_err(|_| {
            // A nine-slot response to a v1 hello is a version/layout refusal,
            // not an arbitrary protocol decoding error.
            ClientError::handshake_with(
                "invalid v1 challenge layout",
                shamir_connect::Error::ChallengeLayout,
            )
        })?;
        if !legacy.server_pub_key.is_empty()
            || !legacy.challenge_sig.is_empty()
            || !legacy.challenge_rotation.is_empty()
        {
            return Err(ClientError::handshake_with(
                "invalid v1 challenge layout",
                shamir_connect::Error::ChallengeLayout,
            ));
        }
        legacy
    };
    let salt: [u8; 16] = ch_wire.salt.as_slice().try_into().map_err(|_| {
        if version == ProtocolVersion(2) {
            ClientError::handshake_with(
                "invalid challenge layout",
                shamir_connect::Error::ChallengeLayout,
            )
        } else {
            ClientError::Protocol(format!("salt size {}", ch_wire.salt.len()))
        }
    })?;
    let server_nonce: [u8; 32] = ch_wire.server_nonce.as_slice().try_into().map_err(|_| {
        if version == ProtocolVersion(2) {
            ClientError::handshake_with(
                "invalid challenge layout",
                shamir_connect::Error::ChallengeLayout,
            )
        } else {
            ClientError::Protocol(format!("server_nonce size {}", ch_wire.server_nonce.len()))
        }
    })?;
    let challenge = ServerChallenge {
        salt,
        kdf_params: KdfParams {
            memory_kb: ch_wire.memory_kb,
            time: ch_wire.time,
            parallelism: ch_wire.parallelism,
            argon2_version: ch_wire.argon2_version,
        },
        server_nonce,
    };
    let server_pub_key = if version == ProtocolVersion(2) {
        let key: [u8; 32] = ch_wire.server_pub_key.as_slice().try_into().map_err(|_| {
            ClientError::handshake_with(
                "invalid challenge layout",
                shamir_connect::Error::ChallengeLayout,
            )
        })?;
        let challenge_sig: [u8; 64] =
            ch_wire.challenge_sig.as_slice().try_into().map_err(|_| {
                ClientError::handshake_with(
                    "invalid challenge layout",
                    shamir_connect::Error::ChallengeLayout,
                )
            })?;
        if challenge_sig.iter().all(|byte| *byte == 0) {
            return Err(ClientError::handshake_with(
                "invalid challenge signature",
                shamir_connect::Error::ServerIdentityChanged,
            ));
        }
        let challenge_rotation = if ch_wire.challenge_rotation.is_empty() {
            None
        } else {
            Some(
                ChallengeRotationWire::decode_bin(&ch_wire.challenge_rotation)
                    .map_err(|error| ClientError::handshake_with(error.to_string(), error))?
                    .into_payload()
                    .map_err(|error| ClientError::handshake_with(error.to_string(), error))?,
            )
        };
        let challenge_v2 = ServerChallengeV2 {
            challenge: challenge.clone(),
            server_pub_key: Some(key),
            challenge_sig: Some(challenge_sig),
            challenge_rotation,
        };
        let now_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .min(u64::MAX as u128) as u64;
        hs.verify_challenge_identity(&challenge_v2, now_ns)
            .map_err(|error| ClientError::handshake_with(error.to_string(), error))?;
        key
    } else {
        [0; 32]
    };

    challenge
        .kdf_params
        .validate_client_limits()
        .map_err(|error| ClientError::handshake_with(error.to_string(), error))?;

    // Step 3: derive proof (Argon2id ~50ms-2s — spawn_blocking so
    // it doesn't stall the tokio worker thread).
    // Wrap the working copy in `Zeroizing` so it is wiped on EVERY exit
    // path of the blocking closure (including a `process_challenge`
    // error), not only the success path.
    let mut password_buf = Zeroizing::new(req.password.to_vec());
    let challenge_clone = challenge.clone();
    mark_phase(req.phase, PHASE_KDF);
    let (hs_ret, result) = tokio::task::spawn_blocking(move || {
        let res = hs.process_challenge_version(&challenge_clone, &mut password_buf, version);
        (hs, res)
    })
    .await
    .map_err(|e| ClientError::handshake_with("Argon2 spawn_blocking", e))?;
    hs = hs_ret;
    // KDF is done: the remaining waits (proof write, `auth_ok` read) are
    // SCRAM I/O again — a timeout here must not be labelled `kdf`.
    mark_phase(req.phase, PHASE_SCRAM);
    let (proof, derived, auth_message) =
        result.map_err(|e| ClientError::handshake_with(e.to_string(), e))?;

    // Step 4: send proof
    let proof_wire = WireClientProof {
        client_proof: proof.to_vec(),
    };
    write_frame(&mut *w, &rmp_serde::to_vec(&proof_wire)?)
        .await
        .map_err(|e| ClientError::transport("send proof", e))?;

    // Step 5: auth_ok
    let ok_bytes = read_frame(&mut *r, MAX_PRE_AUTH_FRAME)
        .await
        .map_err(|e| ClientError::transport("read auth_ok", e))?;
    let ok_envelope = decode_auth_ok_envelope(&ok_bytes)?;
    if version == ProtocolVersion(2) && ok_envelope.server_pub_key.as_slice() != server_pub_key {
        return Err(ClientError::handshake_with(
            "server identity continuity failure",
            shamir_connect::Error::ServerIdentityChanged,
        ));
    }
    let ok_wire = ok_envelope.parse_recovery()?;
    let verified = verify_auth_ok(
        &mut hs,
        &ok_wire,
        &derived,
        &auth_message,
        req.trusted_pin,
        if version == ProtocolVersion(2) {
            Some(server_pub_key)
        } else {
            None
        },
    )?;

    Ok(ScramOutcome {
        verified,
        server_query_version: ok_wire.server_query_version,
        kdf_upgrade_required: ok_wire.kdf_upgrade_required.unwrap_or(false),
    })
}

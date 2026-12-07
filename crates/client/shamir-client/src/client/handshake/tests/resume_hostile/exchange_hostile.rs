//! Mutation matrices for the hostile resume exchange decoders.
//!
//! Oracles: typed refusal OR a decoded value that differs from the seed
//! (checksum-free format). An acceptance reproducing the seed after a real
//! byte change is a RED FINDING against the decode site named in the panic:
//! - `client/handshake/resume.rs:66` (`WireResumeProofOk`, bound)
//! - `client/handshake/resume.rs:84` (`WireResumeOk`, bound)
//! - `client/handshake/resume.rs:185` (`WireResumeOk`, unbound)
//!
//! The sync matrices replay the exact production decode call from those
//! lines (`rmp_serde::from_slice` over the read frame); the async exchange
//! tests drive the real `resume_wire_exchange`/`_unbound` over duplex pipes.
//!
//! Limitation note: the earlier fabricated map32/map16 "inflated count"
//! mutations were removed from this matrix. They spliced count bytes at an
//! ASSUMED byte index (0x00 header, splice at 1) instead of deriving the
//! position from the parsed MessagePack, so their inputs were not
//! header-faithful. No hand header walker is implemented here either; that
//! is deliberately out of scope for this matrix.

use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::types::BindingMode;
use shamir_transport_tcp::framing::{read_frame, FrameError, MAX_FRAME_SIZE_DEFAULT};
use tokio::io::AsyncWriteExt;
use zeroize::Zeroizing;

use super::harness::{
    frame, hex, ok_seed, proof_seed, watched, watched_sync, wire_halves, ProofOkSer, ResumeOkSer,
    Rng,
};
use crate::client::handshake::wire::{WireResumeOk, WireResumeProofOk};
use crate::client::handshake::{resume_wire_exchange, resume_wire_exchange_unbound};
use crate::client::{take_resume_wipes, ProtectedResumeBuffer};
use crate::error::{ClientError, CloseCause};

const NONCE: [u8; 32] = [0x11_u8; 32];

/// The client's proof-init frame as the peer reads it.
#[derive(serde::Deserialize)]
struct ProofInitSeen {
    client_nonce: Vec<u8>,
}
const EXPORTER: [u8; 32] = [0x22_u8; 32];
const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const RANDOM_CASES: usize = 12;

fn pinned_hash() -> [u8; 32] {
    shamir_connect::common::crypto::sha256(&Ed25519Keypair::from_seed(&[7_u8; 32]).public_bytes())
}

/// Distinct outcomes; never converted into a `ClientError`.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Typed decoder refusal.
    Refused,
    /// Accepted; decoded value equals the seed (RED after a real change).
    AcceptedSame,
    /// Accepted with a different decoded value (checksum-free tolerance).
    AcceptedDifferent,
}

/// Per-case outcome: the [`Verdict`] plus, when accepted with a changed
/// value, whether decode → re-encode (via the Serialize mirror) → decode is
/// stable (reproduces the same decoded values).
#[derive(Debug, PartialEq, Eq)]
struct CaseResult {
    verdict: Verdict,
    reencode_stable: Option<bool>,
}

/// `true` iff the decoded proof round-trips through the Serialize mirror.
fn proof_ok_stable(proof: &WireResumeProofOk) -> bool {
    let mirror = ProofOkSer {
        server_pub_key: proof.server_pub_key.clone(),
        signature: proof.signature.clone(),
    };
    let bytes = rmp_serde::to_vec(&mirror).expect("re-encode proof-ok mirror");
    match rmp_serde::from_slice::<WireResumeProofOk>(&bytes) {
        Ok(second) => {
            second.server_pub_key == proof.server_pub_key && second.signature == proof.signature
        }
        Err(_) => false,
    }
}

/// `true` iff the decoded resume-OK round-trips through the Serialize mirror.
fn resume_ok_stable(ok: &WireResumeOk) -> bool {
    let mirror = ResumeOkSer {
        session_id: ok.session_id.clone(),
        expires_at_ns: ok.expires_at_ns,
        resumption_ticket: ok.resumption_ticket[..].to_vec(),
        resumption_expires_at_ns: ok.resumption_expires_at_ns,
        server_query_version: ok.server_query_version,
    };
    let bytes = rmp_serde::to_vec(&mirror).expect("re-encode resume-ok mirror");
    match rmp_serde::from_slice::<WireResumeOk>(&bytes) {
        Ok(second) => {
            second.session_id == ok.session_id
                && second.expires_at_ns == ok.expires_at_ns
                && second.resumption_ticket[..] == ok.resumption_ticket[..]
                && second.resumption_expires_at_ns == ok.resumption_expires_at_ns
                && second.server_query_version == ok.server_query_version
        }
        Err(_) => false,
    }
}

/// Production decode of `resume.rs:66` classified against the seed values.
fn decode_proof(payload: &[u8]) -> CaseResult {
    let seed_kp = Ed25519Keypair::from_seed(&[7_u8; 32]);
    let msg = shamir_connect::common::identity::resume_proof_message(&NONCE, &EXPORTER);
    let expected_sig = seed_kp.sign(&msg).to_vec();
    let expected_pub = seed_kp.public_bytes().to_vec();
    match rmp_serde::from_slice::<WireResumeProofOk>(payload) {
        Ok(proof) => {
            let verdict = if proof.server_pub_key == expected_pub && proof.signature == expected_sig
            {
                Verdict::AcceptedSame
            } else {
                Verdict::AcceptedDifferent
            };
            let reencode_stable = proof_ok_stable(&proof);
            CaseResult {
                verdict,
                reencode_stable: Some(reencode_stable),
            }
        }
        Err(_) => CaseResult {
            verdict: Verdict::Refused,
            reencode_stable: None,
        },
    }
}

/// Production decode of `resume.rs:84`/`resume.rs:185` classified against
/// the seed values.
fn decode_ok(payload: &[u8]) -> CaseResult {
    let expected = ok_seed().1;
    match rmp_serde::from_slice::<WireResumeOk>(payload) {
        Ok(ok) => {
            let verdict = if ok.session_id == expected.session_id
                && ok.expires_at_ns == expected.expires_at_ns
                && ok.resumption_ticket[..] == expected.resumption_ticket[..]
                && ok.resumption_expires_at_ns == expected.resumption_expires_at_ns
                && ok.server_query_version == expected.server_query_version
            {
                Verdict::AcceptedSame
            } else {
                Verdict::AcceptedDifferent
            };
            let reencode_stable = resume_ok_stable(&ok);
            CaseResult {
                verdict,
                reencode_stable: Some(reencode_stable),
            }
        }
        Err(_) => CaseResult {
            verdict: Verdict::Refused,
            reencode_stable: None,
        },
    }
}

/// Shared assertion for a mutated matrix case: typed refusal OR
/// accepted-different with decode → re-encode → decode stability. Mutations
/// without a single changed byte (prefix/random/nesting) pass `None` for the
/// offset/byte and the diagnostic reports them as `n/a`; replacements pass
/// the numeric offset/byte. Hex input is capped at 128 bytes by [`hex`].
fn assert_mutated_verdict(
    case: &str,
    site: &str,
    input: &[u8],
    offset: Option<usize>,
    byte: Option<u8>,
    result: &CaseResult,
) {
    let (offset_repr, byte_repr) = match (offset, byte) {
        (Some(offset), Some(byte)) => (offset.to_string(), format!("{byte:#04x}")),
        _ => ("n/a".to_owned(), "n/a".to_owned()),
    };
    let diag = format!(
        "case={case} offset={offset_repr} byte={byte_repr} input={} site={site}",
        hex(input)
    );
    assert_ne!(
        result.verdict,
        Verdict::AcceptedSame,
        "RED FINDING candidate (accepted with seed values after a real change) {diag}"
    );
    if result.verdict == Verdict::AcceptedDifferent {
        assert_eq!(
            result.reencode_stable,
            Some(true),
            "unstable decode→re-encode→decode {diag}"
        );
    }
}

fn proof_payload() -> Vec<u8> {
    let seed_kp = Ed25519Keypair::from_seed(&[7_u8; 32]);
    proof_seed(&seed_kp, &NONCE, &EXPORTER)
}

/// Property 3 matrix: empty, every proper prefix, single-byte replacements
/// at EVERY byte offset, nesting bomb, random strings.
fn run_matrix(site: &'static str, payload: &[u8], decode: fn(&[u8]) -> CaseResult) {
    let len = payload.len();

    // Accepted-seed control: the unmutated producer seed decodes to the seed
    // values (compared as decoded values) AND is canonical/stable: decode →
    // re-encode (Serialize mirror) → decode reproduces the seed values.
    let control = decode(payload);
    assert_eq!(
        control.verdict,
        Verdict::AcceptedSame,
        "control seed must decode to itself site={site}"
    );
    assert_eq!(
        control.reencode_stable,
        Some(true),
        "unmutated control seed must be decode→re-encode→decode stable site={site}"
    );

    // Empty input — routed through the shared helper (offset/byte `None`,
    // rendered as n/a) so the AcceptedDifferent stability arm is enforced.
    let empty: Vec<u8> = Vec::new();
    let case = "empty";
    let result = watched_sync(case, &empty, decode);
    assert_mutated_verdict(case, site, &empty, None, None, &result);

    // Every proper prefix.
    for end in 0..len {
        let input = payload[..end].to_vec();
        let case = format!("prefix/{end}");
        let result = watched_sync(&case, &input, decode);
        assert_mutated_verdict(&case, site, &input, None, None, &result);
    }

    // Single-byte replacements at EVERY byte offset (no stride). A flip that
    // changes nothing (payload[offset] == byte) is asserted to be the ONLY
    // skip reason and skipped as vacuous.
    for offset in 0..len {
        for byte in REPLACEMENTS {
            if payload[offset] == byte {
                // Unchanged skip: the byte already equals the replacement, so
                // the input is the unmutated control — nothing to assert.
                continue;
            }
            let mut input = payload.to_vec();
            input[offset] = byte;
            let case = format!("replace/{offset}/{byte:#04x}");
            let result = watched_sync(&case, &input, decode);
            assert_mutated_verdict(&case, site, &input, Some(offset), Some(byte), &result);
        }
    }

    // Nesting bomb far beyond the decoder's documented depth bound, built by
    // repetition: map {"a": map {1: map {1: ... leaf}}} — real nesting, one
    // marker pair repeated, not repeated `[nil]`.
    let mut bomb = vec![0x81_u8, 0xa1, 0x61];
    for _ in 0..10_000_usize {
        bomb.push(0x81);
        bomb.push(0x01);
    }
    bomb.push(0x01);
    let case = "nesting/10000";
    let result = watched_sync(case, &bomb, decode);
    assert_eq!(
        result.verdict,
        Verdict::Refused,
        "depth-10000 nesting must be refused case={case} offset=n/a byte=n/a input={} site={site}",
        hex(&bomb)
    );

    // Pseudo-random byte strings (fixed seed).
    let mut rng = Rng::new(0x5eed_2174_9e37_79b9);
    for index in 0..RANDOM_CASES {
        let mut input = vec![0_u8; len];
        rng.fill(&mut input);
        let case = format!("random/{index}");
        let result = watched_sync(&case, &input, decode);
        assert_mutated_verdict(&case, site, &input, None, None, &result);
    }
}

#[test]
fn proof_ok_decode_matrix() {
    let payload = proof_payload();
    run_matrix("resume.rs:66 (WireResumeProofOk)", &payload, decode_proof);
}

#[test]
fn resume_ok_decode_matrix() {
    let (payload, _) = ok_seed();
    run_matrix("resume.rs:84/185 (WireResumeOk)", &payload, decode_ok);
}

#[tokio::test(flavor = "current_thread")]
async fn accepted_seed_control_bound_exchange() {
    let seed_kp = Ed25519Keypair::from_seed(&[7_u8; 32]);
    let (ok_bytes, expect) = ok_seed();

    let (mut client_reader, mut client_writer, mut c2s, mut s2c) = wire_halves().await;
    let ok_for_peer = ok_bytes.clone();
    let peer = tokio::spawn(async move {
        let proof_init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("proof init");
        // The client draws a fresh nonce: the proof must sign THAT nonce.
        let seen: ProofInitSeen = rmp_serde::from_slice(&proof_init).expect("proof init decodes");
        let nonce: [u8; 32] = seen
            .client_nonce
            .as_slice()
            .try_into()
            .expect("32-byte client nonce");
        let proof = proof_seed(&seed_kp, &nonce, &EXPORTER);
        s2c.write_all(&frame(&proof)).await.expect("send proof");
        let init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("resume init after valid proof");
        assert!(!init.is_empty(), "ticket must be written after valid proof");
        s2c.write_all(&frame(&ok_for_peer)).await.expect("send ok");
    });
    let resumed = watched("control/bound", &ok_bytes, async {
        resume_wire_exchange(
            &mut client_reader,
            &mut client_writer,
            ProtectedResumeBuffer(Zeroizing::new(vec![0xaa; 64])),
            pinned_hash(),
            EXPORTER,
        )
        .await
        .expect("valid exchange must succeed")
    })
    .await;
    peer.await.expect("peer task");
    assert_eq!(resumed.session_id, expect.session_id);
    assert_eq!(resumed.expires_at_ns, expect.expires_at_ns);
    assert_eq!(
        resumed.resumption_ticket.as_ref().map(|t| t.as_slice()),
        Some(&expect.resumption_ticket[..])
    );
    assert_eq!(
        resumed.resumption_expires_at_ns,
        Some(expect.resumption_expires_at_ns)
    );
    assert_eq!(resumed.server_query_version, expect.server_query_version);
}

#[tokio::test(flavor = "current_thread")]
async fn accepted_seed_control_unbound_exchange() {
    let (ok_bytes, expect) = ok_seed();
    let (mut client_reader, mut client_writer, mut c2s, mut s2c) = wire_halves().await;
    let peer_ok = ok_bytes.clone();
    let peer = tokio::spawn(async move {
        let init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("resume init is the first frame when unbound");
        assert!(!init.is_empty());
        s2c.write_all(&frame(&peer_ok)).await.expect("send ok");
    });
    let resumed = watched("control/unbound", &ok_bytes, async {
        resume_wire_exchange_unbound(
            &mut client_reader,
            &mut client_writer,
            ProtectedResumeBuffer(Zeroizing::new(vec![0xab; 64])),
            BindingMode::None,
        )
        .await
        .expect("valid unbound exchange must succeed")
    })
    .await;
    peer.await.expect("peer task");
    assert_eq!(resumed.session_id, expect.session_id);
    assert_eq!(resumed.server_query_version, expect.server_query_version);
}

/// State after refusal: a hostile proof-OK payload must be refused by the
/// bound exchange and the peer must observe ZERO further bytes — no ticket
/// byte may be written after an unverified identity (resume.rs:35-92).
#[tokio::test(flavor = "current_thread")]
async fn hostile_proof_refusal_writes_no_ticket() {
    let mut payload = proof_payload();
    let offset = payload.len() - 1;
    payload[offset] ^= 0xff; // corrupt the signature's last byte
    let input = frame(&payload);

    let (mut client_reader, mut client_writer, mut c2s, mut s2c) = wire_halves().await;
    let peer_input = input.clone();
    let peer = tokio::spawn(async move {
        let _init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("proof init frame");
        s2c.write_all(&peer_input)
            .await
            .expect("send hostile proof");
        let mut rest = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut c2s, &mut rest)
            .await
            .expect("read to eof");
        assert!(
            rest.is_empty(),
            "peer must receive ZERO bytes after a hostile proof, got {} bytes",
            rest.len()
        );
    });
    let result = watched("state/hostile-proof", &input, async {
        resume_wire_exchange(
            &mut client_reader,
            &mut client_writer,
            ProtectedResumeBuffer(Zeroizing::new(vec![0xac; 64])),
            pinned_hash(),
            EXPORTER,
        )
        .await
    })
    .await;
    drop(client_reader);
    drop(client_writer);
    peer.await.expect("peer task");
    let shown = result.as_ref().map(|_| ());
    assert!(
        matches!(
            result,
            Err(ClientError::Handshake { .. }
                | ClientError::Protocol(_)
                | ClientError::ConnectionClosed(CloseCause::PeerEof))
        ),
        "hostile proof must be a typed refusal, got {shown:?}"
    );
}

/// Unbound exchange: refusal is typed and the input ticket allocation is
/// wiped (observable state via `take_resume_wipes`). The hostile input is a
/// proper prefix of the real producer seed (`ok_seed()`): decoder-reaching
/// bytes from the real encoder, truncated, with no hand-spliced header.
#[tokio::test(flavor = "current_thread")]
async fn unbound_hostile_ok_refused_typed_and_wiped() {
    let (seed, _) = ok_seed();
    let prefix_len = 8; // short proper prefix: truncated real map, not fabricated
    let payload = seed[..prefix_len].to_vec();
    let input = frame(&payload);

    let (mut client_reader, mut client_writer, mut c2s, mut s2c) = wire_halves().await;
    let peer_input = input.clone();
    let peer = tokio::spawn(async move {
        let _init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("resume init");
        s2c.write_all(&peer_input).await.expect("send hostile ok");
        drop(s2c);
    });
    take_resume_wipes();
    let result = watched("unbound/hostile-ok", &input, async {
        resume_wire_exchange_unbound(
            &mut client_reader,
            &mut client_writer,
            ProtectedResumeBuffer(Zeroizing::new(vec![0xad; 72])),
            BindingMode::None,
        )
        .await
    })
    .await;
    peer.await.expect("peer task");
    let shown = result.as_ref().map(|_| ());
    assert!(
        matches!(result, Err(ClientError::Decode(_))),
        "truncated real-seed prefix must be a typed Decode refusal \
         prefix_len={prefix_len} input={}, got {shown:?}",
        hex(&payload)
    );
    assert!(
        take_resume_wipes().contains(&(72, true, true)),
        "input ticket allocation must be wiped after the refusal"
    );
}

/// Peer close/EOF mid-exchange is a typed connection-closed error, not a
/// panic (unbound profile: EOF while awaiting the resume-OK frame).
#[tokio::test(flavor = "current_thread")]
async fn unbound_peer_eof_mid_exchange_typed() {
    let (mut client_reader, mut client_writer, mut c2s, s2c) = wire_halves().await;
    let peer = tokio::spawn(async move {
        let _init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("resume init");
        drop(s2c);
    });
    let result = watched("unbound/eof", &[], async {
        resume_wire_exchange_unbound(
            &mut client_reader,
            &mut client_writer,
            ProtectedResumeBuffer(Zeroizing::new(vec![0xae; 64])),
            BindingMode::None,
        )
        .await
    })
    .await;
    peer.await.expect("peer task");
    let shown = result.as_ref().map(|_| ());
    assert!(
        matches!(
            result,
            Err(ClientError::ConnectionClosed(CloseCause::PeerEof) | ClientError::Handshake { .. })
                | Err(ClientError::Transport {
                    source: FrameError::PeerEof,
                    ..
                })
        ),
        "peer EOF must be typed, got {shown:?}"
    );
}

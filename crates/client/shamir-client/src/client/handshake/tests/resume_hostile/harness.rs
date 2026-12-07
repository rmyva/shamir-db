//! Shared harness: xorshift PRNG, watchdogs, producer seeds, duplex halves.

use std::fmt::Write as _;

use serde::Serialize;
use shamir_connect::common::crypto::Ed25519Keypair;
use tokio::io::{duplex, split};

/// Serialize mirror of `WireResumeProofOk` (production type is
/// Deserialize-only, `client/handshake/wire.rs:56`).
#[derive(Serialize)]
pub(super) struct ProofOkSer {
    #[serde(with = "serde_bytes")]
    pub(super) server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub(super) signature: Vec<u8>,
}

/// Serialize mirror of `WireResumeOk` (production type is Deserialize-only,
/// `client/handshake/wire.rs:65`).
#[derive(Serialize)]
pub(super) struct ResumeOkSer {
    #[serde(with = "serde_bytes")]
    pub(super) session_id: Vec<u8>,
    pub(super) expires_at_ns: u64,
    #[serde(with = "serde_bytes")]
    pub(super) resumption_ticket: Vec<u8>,
    pub(super) resumption_expires_at_ns: u64,
    pub(super) server_query_version: u8,
}

/// Decoded values the unmutated resume-OK seed must produce.
pub(super) struct OkExpectation {
    pub(super) session_id: [u8; 32],
    pub(super) expires_at_ns: u64,
    pub(super) resumption_ticket: Vec<u8>,
    pub(super) resumption_expires_at_ns: u64,
    pub(super) server_query_version: u8,
}

/// Producer seed for the proof-OK message (real encoder, fixed keypair).
pub(super) fn proof_seed(kp: &Ed25519Keypair, nonce: &[u8; 32], exporter: &[u8; 32]) -> Vec<u8> {
    let msg = shamir_connect::common::identity::resume_proof_message(nonce, exporter);
    let proof = ProofOkSer {
        server_pub_key: kp.public_bytes().to_vec(),
        signature: kp.sign(&msg).to_vec(),
    };
    rmp_serde::to_vec(&proof).expect("encode proof-ok seed")
}

/// Producer seed for the resume-OK message plus its expected decode.
pub(super) fn ok_seed() -> (Vec<u8>, OkExpectation) {
    let seed = ResumeOkSer {
        session_id: vec![0x42_u8; 32],
        expires_at_ns: 999_000_000_000,
        resumption_ticket: vec![0xDD_u8; 48],
        resumption_expires_at_ns: 888_000_000_000,
        server_query_version: 2,
    };
    let bytes = rmp_serde::to_vec(&seed).expect("encode resume-ok seed");
    (
        bytes,
        OkExpectation {
            session_id: [0x42_u8; 32],
            expires_at_ns: 999_000_000_000,
            resumption_ticket: vec![0xDD_u8; 48],
            resumption_expires_at_ns: 888_000_000_000,
            server_query_version: 2,
        },
    )
}

/// Production frame grammar of `read_resume_frame`: BE u32 length prefix.
pub(super) fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(payload);
    out
}

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes.iter().take(128) {
        let _ = write!(out, "{byte:02x}");
    }
    if bytes.len() > 128 {
        out.push_str("...");
    }
    out
}

/// Deterministic xorshift PRNG; fixed seed, no OS entropy (property 1).
pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(super) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub(super) fn fill(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let word = self.next().to_le_bytes();
            let take = chunk.len();
            chunk.copy_from_slice(&word[..take]);
        }
    }
}

/// Sync watchdog for pure-decode cases. A timed-out `std::thread` cannot be
/// preempted: a CPU loop that never awaits keeps running on the abandoned
/// worker; the watchdog only bounds observation, not execution.
pub(super) fn watched_sync<T: Send + 'static>(
    case: &str,
    input: &[u8],
    check: impl FnOnce(&[u8]) -> T + Send + 'static,
) -> T {
    let owned = input.to_vec();
    let diag = hex(input);
    let name = case.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let _ = tx.send(check(&owned));
        })
        .expect("spawn decode worker");
    match rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(value) => value,
        Err(err) => panic!("watchdog case={name} err={err} input={diag}"),
    }
}

/// Async watchdog: drops the future on expiry, so the case truly stops.
pub(super) async fn watched<T>(
    case: &str,
    input: &[u8],
    fut: impl std::future::Future<Output = T>,
) -> T {
    let diag = hex(input);
    let name = case.to_owned();
    match tokio::time::timeout(std::time::Duration::from_secs(2), fut).await {
        Ok(value) => value,
        Err(_) => panic!("watchdog case={name} timed out input={diag}"),
    }
}

/// Duplex halves for a full exchange: client-side reader/writer plus the
/// test-held server-side halves.
pub(super) async fn wire_halves() -> (
    tokio::io::ReadHalf<tokio::io::DuplexStream>,
    tokio::io::WriteHalf<tokio::io::DuplexStream>,
    tokio::io::DuplexStream,
    tokio::io::DuplexStream,
) {
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);
    let (client_reader, _) = split(s2c_client);
    let (_, client_writer) = split(c2s_client);
    (client_reader, client_writer, c2s_server, s2c_server)
}

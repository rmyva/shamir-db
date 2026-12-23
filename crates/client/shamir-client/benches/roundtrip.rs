//! Client envelope encode-path benchmarks for `shamir-client`.
//!
//! Run: `cargo bench -p shamir-client --bench roundtrip`
//!
//! Wire format (TRANSPORT_TCP §2): `[u32_be length][msgpack: length bytes]`.
//!
//! Compares the two client request-encode paths over a real `duplex` pipe
//! (the write must be actual I/O or the optimizer could drop it):
//!
//! - `client/envelope/preframed/<size>` — **new path**: sign a real
//!   proof-carrying request frame over the authenticated envelope, msgpack
//!   encode it into a scratch `Vec<u8>` whose first 4 bytes are a
//!   placeholder, patch the BE length prefix in place, then
//!   `write_frame_prereserved` (no payload memcpy).
//! - `client/envelope/to_msgpack_baseline/<size>` — **old path**:
//!   `RequestEnvelopeRef::to_msgpack()` allocates its own buffer, then
//!   `write_frame` copies length + payload into the socket.
//!
//! Payload bodies are msgpack encodings of a public `DbRequest` variant
//! whose byte-array field makes the size directly controllable:
//! `DbRequest::ChangePasswordChallenge { client_nonce_cp }` with a nonce
//! of exactly `size` bytes.
//!
//! Migrated to the fixed-iteration harness (`bench_scale_tool`, `async`
//! feature): a fresh `duplex` pair is required every iteration (a shared
//! (a shared pipe would accumulate unread bytes / EOF state across iterations), so
//! every variant uses `bench_batched_async` — body build and scratch
//! allocation happen in the untimed `setup`, the encode + frame write is
//! the timed `routine`.

use std::hint::black_box;

use bench_scale_tool::Harness;
use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::envelope::RequestEnvelopeRef;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::DbRequest;
use shamir_transport_tcp::framing::{write_frame, write_frame_prereserved};
use tokio::io::duplex;
use zeroize::Zeroizing;

/// Dummy bearer session id (all zeros — length is what matters on the wire).
const SESSION_ID: [u8; 32] = [0u8; 32];

/// Deterministic bench handle and holder MAC key (matches the client's
/// proof-frame construction shape; only the encoded size matters here).
const HANDLE: [u8; 32] = [0x42; 32];
const HOLDER_KEY: [u8; 32] = [0x45; 32];

/// Sizes spanning the typical request-payload range: small point-reads up
/// to large batch inserts.
const SIZES: [usize; 3] = [64, 1024, 64 * 1024];

/// Build a `DbRequest` whose msgpack encoding is roughly `size` bytes:
/// `ChangePasswordChallenge` carries one byte-array field
/// (`client_nonce_cp`), so the encoded body tracks the nonce length.
fn make_body(size: usize) -> Vec<u8> {
    let req = DbRequest::ChangePasswordChallenge {
        client_nonce_cp: vec![0xaau8; size],
    };
    wire_encode(&req).expect("DbRequest encodes")
}

fn main() {
    let mut h = Harness::new("roundtrip", env!("CARGO_MANIFEST_DIR"));

    // --- client/envelope/preframed/<size> -----------------------------------
    // Prereserved path: the scratch buffer is allocated (untimed) in setup
    // with room for the 4-byte prefix; the timed routine clears + fills it,
    // patches the prefix, and writes it with no payload memcpy.
    for size in SIZES {
        let body = make_body(size);
        let id = format!("client/envelope/preframed/{size}");
        h.bench_batched_async(
            &id,
            move || {
                let body = body.clone();
                async move { (body, Vec::<u8>::with_capacity(4 + size + 64)) }
            },
            move |(body, mut buf)| async move {
                let buf_cap = size + 1024;
                let (mut w, r) = duplex(buf_cap);
                buf.clear();
                let envelope = AuthenticatedRequestEnvelope {
                    handle_digest: SessionHandle::from_bytes(HANDLE).digest(),
                    generation: 1,
                    connection_nonce: [0x44; 32],
                    generation_nonce: [0x43; 32],
                    sequence: 0,
                    request_id: Some(1),
                    body,
                };
                let signer = HolderSigner::Mac(Zeroizing::new(HOLDER_KEY));
                let frame = ProofRequestFrame::sign(envelope, &signer).expect("proof frame signs");
                let payload = frame.to_msgpack().expect("proof frame encodes");
                buf.extend_from_slice(&[0; 4]); // placeholder length prefix
                buf.extend_from_slice(&payload);
                let len = payload.len() as u32;
                buf[..4].copy_from_slice(&len.to_be_bytes());
                write_frame_prereserved(&mut w, &buf).await.unwrap();
                black_box(&buf);
                black_box(&r);
            },
        );
    }

    // --- client/envelope/to_msgpack_baseline/<size> -------------------------
    // OLD path baseline: `to_msgpack()` allocates its own output buffer,
    // then `write_frame` prepends the length prefix (an extra copy of the
    // whole payload into the writer's scratch). CI compares this against
    // the prereserved path above to quantify the improvement.
    for size in SIZES {
        let body = make_body(size);
        let id = format!("client/envelope/to_msgpack_baseline/{size}");
        h.bench_batched_async(
            &id,
            move || {
                let body = body.clone();
                async move { body }
            },
            move |body| async move {
                let buf_cap = size + 1024;
                let (mut w, r) = duplex(buf_cap);
                let envelope = RequestEnvelopeRef {
                    session_id: &SESSION_ID,
                    request_id: Some(1),
                    req: &body,
                };
                let bytes = envelope.to_msgpack().expect("envelope encodes");
                write_frame(&mut w, &bytes).await.unwrap();
                black_box(bytes);
                black_box(&r);
            },
        );
    }

    h.run();
}

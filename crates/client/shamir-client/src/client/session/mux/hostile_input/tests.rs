//! Resume-frame length, close and EOF checks against `read_resume_frame`.
//!
//! Framing inputs are produced with the production framing writer
//! (`shamir_transport_tcp::framing::write_frame`, wire format
//! `[u32_be length][bytes]`, `crates/net/shamir-transport-tcp/src/framing.rs`);
//! over-length declarations are patches of the writer's own 4-byte header at
//! offset 0 rather than hand-typed fixtures. The graceful-close sentinel is
//! produced by `write_close`.
//!
//! Allocation oracle: the existing single `#[global_allocator]` in
//! `src/tests/auth/allocation_oracle_tests.rs:101` counts per-thread via
//! thread-locals private to that module; no second allocator may be added and
//! the helpers must not be widened, so actual allocator-window measurement
//! remains unavailable under this scope. The over-cap refusal is therefore
//! asserted structurally only: `interner_cache/resume/security.rs:90-101`
//! checks `len > MAX_PRE_AUTH_FRAME` BEFORE `vec![0; len]`, so a declared
//! length above `MAX_PRE_AUTH_FRAME` allocates no body buffer.

use std::fmt::Write;
use std::time::Duration;

use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_transport_tcp::framing::{write_close, write_frame, FrameError};
use tokio::io::{duplex, AsyncWriteExt};
use tokio::time::timeout;

use crate::client::read_resume_frame;

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes.iter().take(128) {
        let _ = write!(out, "{byte:02x}");
    }
    if bytes.len() > 128 {
        out.push_str("...");
    }
    out
}

/// Produces a wire frame with the production framing writer.
async fn framed(payload: &[u8]) -> Vec<u8> {
    let mut wire = Vec::new();
    write_frame(&mut wire, payload)
        .await
        .expect("framing writer refused producer payload");
    wire
}

/// Patches the declared length in the framing writer's own header (offset 0,
/// 4 bytes, big-endian per `framing.rs`).
fn redeclare(wire: &mut [u8], declared: u32) {
    assert!(wire.len() >= 4, "framing writer output too short");
    wire[..4].copy_from_slice(&declared.to_be_bytes());
}

/// tokio futures CAN be preempted by `tokio::time::timeout`, which is the
/// watchdog here (2 s). This does not apply to synchronous CPU loops.
async fn watched(case: &str, input: &[u8]) -> Result<usize, FrameError> {
    let (mut peer, mut reader) = duplex(input.len().max(1) + 8);
    peer.write_all(input).await.expect("peer write");
    drop(peer);
    timeout(Duration::from_secs(2), read_resume_frame(&mut reader))
        .await
        .unwrap_or_else(|_| panic!("watchdog expired case={case} input={}", hex(input)))
        .map(|buffer| buffer.len())
}

#[tokio::test]
async fn accepted_control_and_refusals_are_typed() {
    // Accepted producer-style control, written by the framing writer.
    let body = [0x11u8, 0x22, 0x33, 0x44];
    let control = framed(&body).await;
    assert_eq!(
        watched("resume/control", &control).await.expect("control"),
        4
    );

    // Graceful peer close: length 0 sentinel written by `write_close`.
    let mut close = Vec::new();
    write_close(&mut close).await.expect("close sentinel");
    assert!(
        matches!(
            watched("resume/close", &close).await,
            Err(FrameError::PeerClose)
        ),
        "case=resume/close"
    );

    // One over the cap and u32::MAX: refused before body allocation.
    let mut one_over = framed(&body).await;
    redeclare(&mut one_over, (MAX_PRE_AUTH_FRAME as u64 + 1) as u32);
    assert!(
        matches!(
            watched("resume/one-over-cap", &one_over).await,
            Err(FrameError::TooLarge { .. })
        ),
        "case=resume/one-over-cap input={}",
        hex(&one_over)
    );
    let mut maximum = framed(&body).await;
    redeclare(&mut maximum, u32::MAX);
    assert!(
        matches!(
            watched("resume/u32max", &maximum).await,
            Err(FrameError::TooLarge { .. })
        ),
        "case=resume/u32max input={}",
        hex(&maximum)
    );

    // Mid-body EOF: header announces a body that never arrives.
    let mut eof = framed(&[0u8; 64]).await;
    eof.truncate(4 + 2);
    assert!(
        matches!(
            watched("resume/mid-body", &eof).await,
            Err(FrameError::Io(_))
        ),
        "case=resume/mid-body input={}",
        hex(&eof)
    );
}

#[tokio::test]
async fn header_prefixes_are_typed_refusals() {
    let body = [0x11u8, 0x22, 0x33, 0x44];
    let control = framed(&body).await;
    // Empty input: disconnected between frames -> PeerEof.
    assert!(
        matches!(
            watched("resume/prefix/0", &[]).await,
            Err(FrameError::PeerEof)
        ),
        "case=resume/prefix/0"
    );
    // 1..=3 header bytes then EOF: truncated frame -> Io(UnexpectedEof).
    for end in 1..4usize {
        let input = &control[..end];
        assert!(
            matches!(
                watched(&format!("resume/prefix/{end}"), input).await,
                Err(FrameError::Io(_))
            ),
            "case=resume/prefix/{end} input={}",
            hex(input)
        );
    }
}

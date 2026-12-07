//! Declared-length matrix for `read_resume_frame` (security.rs:84).

use std::fmt::Write as _;
use std::time::Duration;

use serde::Serialize;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_transport_tcp::framing::FrameError;
use tokio::io::{duplex, AsyncWriteExt};

use super::super::{read_resume_frame, serialize_resume};

/// Watchdog: drops the future on expiry, so the case truly stops. The
/// bounded input hex is carried so a timeout names the exact bytes.
async fn watched<T>(case: &str, input: &[u8], fut: impl std::future::Future<Output = T>) -> T {
    match tokio::time::timeout(Duration::from_secs(2), fut).await {
        Ok(value) => value,
        Err(_) => panic!(
            "watchdog case={case} input={} timed out",
            hex_bounded(input)
        ),
    }
}

/// Producer seed from the crate's own serializer (`serialize_resume`,
/// security.rs:39): the only source of the accepted control bytes.
#[derive(Serialize)]
struct SeedValue {
    #[serde(with = "serde_bytes")]
    ticket: Vec<u8>,
    #[serde(with = "serde_bytes")]
    client_nonce: Vec<u8>,
    binding_mode: u8,
}

fn framed_seed() -> Vec<u8> {
    let seed = SeedValue {
        ticket: vec![0xa5_u8; 64],
        client_nonce: vec![0x42_u8; 32],
        binding_mode: 2,
    };
    let body = serialize_resume(&seed, 128).expect("serialize seed");
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&body);
    frame
}

async fn read_from(bytes: &[u8]) -> Result<Vec<u8>, FrameError> {
    let (mut writer, mut reader) = duplex(64 * 1024);
    writer.write_all(bytes).await.expect("write case bytes");
    drop(writer);
    let body = read_resume_frame(&mut reader).await?;
    Ok(body.to_vec())
}

#[tokio::test(flavor = "current_thread")]
async fn accepted_seed_control_roundtrip() {
    let input = framed_seed();
    let body = watched("control/seed", &input, read_from(&input))
        .await
        .expect("unmutated seed must be accepted");
    assert_eq!(body, &input[4..], "control body must equal the seed bytes");
}

#[tokio::test(flavor = "current_thread")]
async fn declared_length_zero_is_peer_close() {
    let err = watched("len/0", &[0, 0, 0, 0], read_from(&[0, 0, 0, 0]))
        .await
        .expect_err("length 0 must be refused (security.rs:94-96)");
    assert!(matches!(err, FrameError::PeerClose), "got {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn partial_header_eof_is_io_unexpected_eof() {
    let err = watched("header/eof", &[0, 0], read_from(&[0, 0]))
        .await
        .expect_err("partial header must be refused");
    assert!(
        matches!(&err, FrameError::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof),
        "got {err}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn empty_stream_is_peer_eof() {
    let err = watched("header/empty", &[], read_from(&[]))
        .await
        .expect_err("empty stream must be refused");
    assert!(matches!(err, FrameError::PeerEof), "got {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn declared_length_at_cap_is_accepted() {
    let body = vec![0x77_u8; MAX_PRE_AUTH_FRAME];
    let mut input = (body.len() as u32).to_be_bytes().to_vec();
    input.extend_from_slice(&body);
    let read = watched("len/max", &input, read_from(&input))
        .await
        .expect("declared length == MAX_PRE_AUTH_FRAME must be accepted");
    assert_eq!(read.len(), MAX_PRE_AUTH_FRAME);
}

/// Lengths above the cap must be refused with `TooLarge` BEFORE the body
/// allocation at security.rs:103. Structural fact: the comparison at
/// security.rs:97-102 precedes the only allocation (`vec![0; len]`).
#[tokio::test(flavor = "current_thread")]
async fn declared_lengths_over_cap_are_refused_before_allocation() {
    for (name, len) in [
        ("len/max-plus-one", MAX_PRE_AUTH_FRAME + 1),
        ("len/2^24", 1 << 24),
        ("len/2^31", 1 << 31),
        ("len/u32-max", u32::MAX as usize),
    ] {
        let input = (len as u32).to_be_bytes().to_vec();
        let err = watched(name, &input, read_from(&input))
            .await
            .expect_err("over-cap declared length must be refused");
        assert!(
            matches!(
                err,
                FrameError::TooLarge {
                    actual,
                    max: MAX_PRE_AUTH_FRAME,
                } if actual == len
            ),
            "case={name} expected TooLarge, got {err}"
        );
    }
}

/// Over-cap 4-byte header followed immediately by a valid seed frame, fed
/// through ONE duplex reader: the first `read_resume_frame` must be
/// `TooLarge`, and the SECOND call on the SAME reader must decode the seed
/// body correctly — proving the refusal did not advance or leak reader
/// state past the rejected header.
#[tokio::test(flavor = "current_thread")]
async fn over_cap_refusal_does_not_advance_reader_state() {
    let seed = framed_seed();
    let mut input = ((MAX_PRE_AUTH_FRAME as u64 + 1) as u32)
        .to_be_bytes()
        .to_vec();
    input.extend_from_slice(&seed);
    let (mut writer, mut reader) = duplex(64 * 1024);
    writer.write_all(&input).await.expect("write hostile+seed");

    let err = watched("state/too-large", &input, read_resume_frame(&mut reader))
        .await
        .err()
        .expect("over-cap declared length must be refused");
    assert!(
        matches!(err, FrameError::TooLarge { .. }),
        "first read must be TooLarge, got {err}"
    );

    let body = watched(
        "state/seed-after-refusal",
        &seed,
        read_resume_frame(&mut reader),
    )
    .await
    .expect("second read on the SAME reader must decode the seed frame");
    assert_eq!(
        body.to_vec(),
        seed[4..],
        "seed body must decode correctly after the refusal"
    );
}

/// Declared length within the cap but fewer bytes available: refused by the
/// exact-body read (security.rs:104), typed io error — no allocation larger
/// than the declared (capped) length can occur. Includes the length=1 edge:
/// one declared byte and NO body bytes available.
#[tokio::test(flavor = "current_thread")]
async fn short_body_is_typed_eof() {
    for (name, len, body_bytes) in [
        ("body/short/len1-nobody", 1_usize, &[][..]),
        ("body/short/len100-two", 100_usize, &[0x11_u8, 0x22][..]),
    ] {
        let mut input = (len as u32).to_be_bytes().to_vec();
        input.extend_from_slice(body_bytes);
        let err = watched(name, &input, read_from(&input))
            .await
            .expect_err("short body must be refused");
        assert!(
            matches!(
                err,
                FrameError::Io(ref io) if io.kind() == std::io::ErrorKind::UnexpectedEof
            ),
            "case={name} input={} expected typed UnexpectedEof, got {err}",
            hex_bounded(&input)
        );
    }
}

/// One shared current-thread runtime for the byte matrices: each awaited
/// case still gets its own 2 s watchdog, without paying total-loop setup
/// overhead per case.
fn hostile_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime")
}

/// Bounded hex dump for diagnostics: at most 128 bytes rendered, with a
/// truncation marker beyond that.
fn hex_bounded(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &b in bytes.iter().take(128) {
        let _ = write!(out, "{b:02x}");
    }
    if bytes.len() > 128 {
        out.push_str("...(truncated)");
    }
    out
}

/// Accepted-seed proper-prefix matrix: the empty input and every proper
/// prefix of the framed producer seed through the actual
/// `read_resume_frame`, each under the 2 s watchdog. Every case must be a
/// typed refusal — `PeerEof` for a cut header or `Io(UnexpectedEof)` for a
/// cut body; nothing partial may be accepted. Offset/byte diagnostics are
/// not applicable here (whole-input truncation, not a single-byte mutation).
#[test]
fn accepted_seed_proper_prefix_matrix_is_typed_refusal() {
    let rt = hostile_runtime();
    let seed = framed_seed();
    let mut cases: Vec<(String, Vec<u8>)> = vec![("prefix/empty".to_owned(), Vec::new())];
    for cut in 1..seed.len() {
        cases.push((format!("prefix/{cut}"), seed[..cut].to_vec()));
    }
    for (name, input) in &cases {
        let result = rt.block_on(watched(name, input, read_from(input)));
        let err = match result {
            Err(err) => err,
            Ok(body) => panic!(
                "case={name} offset=n/a byte=n/a input={} accepted a truncated frame with body len {}",
                hex_bounded(input),
                body.len()
            ),
        };
        assert!(
            matches!(err, FrameError::PeerEof)
                || matches!(err, FrameError::Io(ref io)
                    if io.kind() == std::io::ErrorKind::UnexpectedEof),
            "case={name} offset=n/a byte=n/a input={} expected PeerEof or UnexpectedEof, got {err}",
            hex_bounded(input)
        );
    }
}

/// Every single-byte replacement 00/ff/7f/80 at every offset of the framed
/// seed, through the actual `read_resume_frame`, each under the 2 s
/// watchdog. Unchanged bytes are skipped. Each case must be `Err` or an
/// `Ok` body different from the seed body: accepted mutations of the body
/// bytes come back as the raw bytes the reader produced, so the byte
/// output itself is the raw-reader oracle. Failure diagnostics carry the
/// case name, offset, byte and bounded input hex.
#[test]
fn framed_seed_single_byte_replacement_matrix() {
    let rt = hostile_runtime();
    let seed = framed_seed();
    let seed_body = seed[4..].to_vec();
    for offset in 0..seed.len() {
        for &byte in &[0x00_u8, 0xff, 0x7f, 0x80] {
            if seed[offset] == byte {
                continue;
            }
            let mut input = seed.clone();
            input[offset] = byte;
            let name = format!("byte/{offset}={byte:02x}");
            let ctx = |what: &str| {
                format!(
                    "case={name} offset={offset} byte={byte:02x} input={} {what}",
                    hex_bounded(&input)
                )
            };
            match rt.block_on(watched(&name, &input, read_from(&input))) {
                Err(_) => {}
                Ok(body) => assert_ne!(
                    body,
                    seed_body,
                    "{}",
                    ctx("accepted body must differ from the seed body")
                ),
            }
        }
    }
}

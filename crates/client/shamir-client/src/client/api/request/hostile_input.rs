//! Hostile-input duplex peer tests for the public [`Client::ping`] roundtrip
//! (`client/api/request.rs` `ping` → `roundtrip` → the named-response decode
//! at `request.rs:683`).
//!
//! Every wire seed here is PRODUCER-encoded: the peer builds a real
//! `DbResponse` and serializes it with `rmp_serde::to_vec_named`, then the
//! frame is wrapped in a typed `ResponseEnvelope` exactly like the
//! server-faithful migration harness does. Nothing is hand-typed.
//!
//! Oracles are explicit: an accepted control, or a TYPED refusal
//! (`ClientError` variant + exact diagnostic), or a changed decoded value —
//! never a panic, never an unbounded wait (every await is bounded).
//! Module path: child of `client::api::request`, so the module stays
//! private and production semantics are untouched.

use std::fmt::Write as _;

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_transport_tcp::framing::write_frame;
use tokio::io::AsyncWriteExt as _;

use crate::error::{ClientError, CloseCause};
use crate::tests::schema_migration::harness::{bound, client_on, read_request};

/// Peer half of a fresh `Client::for_test` duplex pair. Destructured into
/// its halves so the client call and the peer script can run under one
/// `tokio::join!` (the request only reaches the wire while the client
/// future is being polled).
struct Peer {
    client: crate::Client,
    to_server: tokio::io::DuplexStream,
    from_client: tokio::io::DuplexStream,
}

async fn peer() -> Peer {
    let (to_server, from_client) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    Peer {
        client: client_on(client_reader, to_server),
        to_server: server_writer,
        from_client,
    }
}

/// Serialize a typed response the way the server does and wrap it in a
/// framed ok envelope for `rid`.
async fn respond_envelope(
    server_writer: &mut tokio::io::DuplexStream,
    rid: Option<u32>,
    response: &DbResponse,
) {
    let payload = rmp_serde::to_vec_named(response).expect("encode DbResponse");
    let envelope = ResponseEnvelope::ok(rid, payload);
    write_frame(
        server_writer,
        &envelope.to_msgpack().expect("encode envelope"),
    )
    .await
    .expect("write response frame");
}

/// Same frame shape, but with RAW payload bytes (hostile mutations of the
/// producer-encoded seed).
async fn respond_raw_payload(
    server_writer: &mut tokio::io::DuplexStream,
    rid: Option<u32>,
    payload: &[u8],
) {
    let envelope = ResponseEnvelope::ok(rid, payload.to_vec());
    write_frame(
        server_writer,
        &envelope.to_msgpack().expect("encode envelope"),
    )
    .await
    .expect("write response frame");
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// The SINGLE expected caller variant for one mutated payload, derived
/// exactly the way production derives it: `rmp_serde::from_slice::<DbResponse>`
/// (`request.rs` roundtrip decode) followed by
/// `crate::visibility::map_response` and the ping's own Pong check
/// (`request.rs:348-352`). No union oracle: every input names exactly one
/// expected outcome and the observed error must equal it.
#[derive(Debug)]
enum Expected {
    /// The mutated bytes no longer decode as a `DbResponse`:
    /// `ClientError::Decode(_)` (the `#[from] rmp_serde::decode::Error` arm).
    Decode,
    /// The bytes decode to a non-Pong response that `map_response` passes
    /// through: the ping's exact `expected Pong response` refusal.
    Pong,
    /// The bytes decode to a `DbResponse::Error` that `map_response` maps:
    /// the exact mapped `ClientError` (equality checked field by field).
    Mapped(ClientError),
}

/// Derive the expected refusal for one mutation from the PRODUCER APIs.
fn expected_for(_case: &str, input: &[u8]) -> Expected {
    let decoded = match rmp_serde::from_slice::<DbResponse>(input) {
        Ok(decoded) => decoded,
        Err(_) => return Expected::Decode,
    };
    if matches!(&decoded, DbResponse::Pong) {
        // Canonical Pong: excluded from the replacement matrix (handled by
        // the dedicated red oracle below); treated as the ping-accepting
        // refusal here purely defensively.
        return Expected::Pong;
    }
    match crate::visibility::map_response(decoded) {
        Err(mapped) => Expected::Mapped(mapped),
        Ok(_) => Expected::Pong,
    }
}

/// Assert the observed caller error IS the one derived expected variant.
fn assert_exact_refusal(case: &str, input: &[u8], err: ClientError, expected: Expected) {
    match (err, expected) {
        (ClientError::Decode(_), Expected::Decode) => {}
        (ClientError::Protocol(message), Expected::Pong) => {
            assert_eq!(message, "expected Pong response", "case={case}");
        }
        (actual, Expected::Mapped(mapped)) => match (mapped, actual) {
            (
                ClientError::Db {
                    code: expected_code,
                    message: expected_message,
                },
                ClientError::Db { code, message },
            ) => {
                assert_eq!(code, expected_code, "case={case} input={}", hex(input));
                assert_eq!(
                    message,
                    expected_message,
                    "case={case} input={}",
                    hex(input)
                );
            }
            (
                ClientError::AsOfVisibilityTimeout {
                    code: expected_code,
                    message: expected_message,
                    requested: expected_requested,
                    visible_through: expected_visible_through,
                    blocking_version: expected_blocking_version,
                },
                ClientError::AsOfVisibilityTimeout {
                    code,
                    message,
                    requested,
                    visible_through,
                    blocking_version,
                },
            ) => {
                assert_eq!(code, expected_code, "case={case} input={}", hex(input));
                assert_eq!(
                    message,
                    expected_message,
                    "case={case} input={}",
                    hex(input)
                );
                assert_eq!(
                    requested,
                    expected_requested,
                    "case={case} input={}",
                    hex(input)
                );
                assert_eq!(
                    visible_through,
                    expected_visible_through,
                    "case={case} input={}",
                    hex(input)
                );
                assert_eq!(
                    blocking_version,
                    expected_blocking_version,
                    "case={case} input={}",
                    hex(input)
                );
            }
            (
                ClientError::AsOfFutureVersion {
                    message: expected_message,
                },
                ClientError::AsOfFutureVersion { message },
            )
            | (
                ClientError::AsOfReopenRequired {
                    message: expected_message,
                },
                ClientError::AsOfReopenRequired { message },
            )
            | (
                ClientError::ResyncRequired {
                    message: expected_message,
                },
                ClientError::ResyncRequired { message },
            )
            | (
                ClientError::VisibilityFutureVersion {
                    message: expected_message,
                },
                ClientError::VisibilityFutureVersion { message },
            )
            | (
                ClientError::VisibilityWaitInvalid {
                    message: expected_message,
                },
                ClientError::VisibilityWaitInvalid { message },
            )
            | (
                ClientError::WriteCommittedVisibilityPending {
                    message: expected_message,
                },
                ClientError::WriteCommittedVisibilityPending { message },
            ) => {
                assert_eq!(
                    message,
                    expected_message,
                    "case={case} input={}",
                    hex(input)
                );
            }
            (expected_variant, actual) => panic!(
                "case={case} input={} classification gap: derived expected {expected_variant:?} \
                 but observed {actual:?}",
                hex(input)
            ),
        },
        (actual, expected) => panic!(
            "case={case} input={} expected {expected:?}, got {actual:?}",
            hex(input)
        ),
    }
}

#[tokio::test]
async fn ping_accepts_producer_encoded_pong() {
    let Peer {
        client,
        mut to_server,
        mut from_client,
    } = peer().await;
    tokio::join!(
        async {
            bound(client.ping())
                .await
                .expect("valid producer Pong must be accepted");
        },
        async {
            let Some((rid, request)) = bound(read_request(&mut from_client)).await else {
                panic!("peer hit EOF before the ping request arrived");
            };
            assert!(matches!(request, DbRequest::Ping), "expected a typed Ping");
            respond_envelope(&mut to_server, rid, &DbResponse::Pong).await;
        }
    );
}

#[tokio::test]
async fn named_error_refusal_is_typed_and_ping_recovers() {
    let Peer {
        client,
        mut to_server,
        mut from_client,
    } = peer().await;
    // Stage 1: the named Error refuses the FIRST ping.
    let (first, ()) = tokio::join!(bound(client.ping()), async {
        let Some((rid, _)) = bound(read_request(&mut from_client)).await else {
            panic!("peer hit EOF before the first ping request arrived");
        };
        respond_envelope(
            &mut to_server,
            rid,
            &DbResponse::Error {
                code: String::from("maintenance"),
                message: String::from("draining"),
            },
        )
        .await;
    });
    let err = first.expect_err("a named Error must refuse the ping");
    // `maintenance` carries none of the mapped special codes, so
    // `visibility/error_mapping.rs` routes it through the generic
    // `ClientError::Db` arm — never `Protocol`.
    match err {
        ClientError::Db { code, message } => {
            assert_eq!(code, "maintenance");
            assert_eq!(message, "draining");
        }
        other => panic!("expected Db, got {other}"),
    }
    // State after refusal: the SAME session must still serve a valid ping.
    let (second, ()) = tokio::join!(bound(client.ping()), async {
        let Some((rid, _)) = bound(read_request(&mut from_client)).await else {
            panic!("peer hit EOF before the recovery ping arrived");
        };
        respond_envelope(&mut to_server, rid, &DbResponse::Pong).await;
    });
    second.expect("a refused ping must not poison the session");
}

/// Mutation matrix derived ENTIRELY from the producer-encoded Pong seed,
/// driven over the real duplex: the empty payload, every proper prefix of
/// the seed, and replacement bytes 00/ff/7f/80 at every actual seed
/// offset (skipping replacements that leave the byte unchanged). Oracle:
/// per input, the SINGLE refusal variant derived from
/// `rmp_serde::from_slice::<DbResponse>` + `visibility::map_response` +
/// the ping's Pong check (see [`Expected`]) — a mutation either fails to
/// decode (`Decode`), decodes to a different named variant (`expected
/// Pong response`), or decodes to an `Error` whose mapped caller variant
/// must be reproduced exactly.
#[tokio::test]
async fn mutated_pong_payloads_are_typed_refusals() {
    let seed = rmp_serde::to_vec_named(&DbResponse::Pong).expect("encode Pong seed");
    let mut mutations: Vec<(String, Vec<u8>)> = Vec::new();
    // Every proper prefix (including the empty payload).
    for end in 0..seed.len() {
        mutations.push((format!("prefix_{end}"), seed[..end].to_vec()));
    }
    // Byte replacements at the actual offsets, skipping BOTH unchanged
    // replacements and replacements that still decode to the canonical
    // Pong (alternate encodings are the dedicated red oracle's concern).
    for (offset, original) in seed.iter().enumerate() {
        for byte in [0x00u8, 0xff, 0x7f, 0x80] {
            if *original == byte {
                continue; // unchanged replacement: skip
            }
            let mut payload = seed.clone();
            payload[offset] = byte;
            if matches!(
                rmp_serde::from_slice::<DbResponse>(&payload),
                Ok(DbResponse::Pong)
            ) {
                continue; // Pong alias: excluded from the matrix
            }
            mutations.push((format!("replace_{offset:02x}_with_{byte:02x}"), payload));
        }
    }
    assert!(
        !mutations.is_empty(),
        "the producer seed must yield at least one mutation"
    );
    for (case, payload) in mutations {
        let Peer {
            client,
            mut to_server,
            mut from_client,
        } = peer().await;
        let (outcome, ()) = tokio::join!(bound(client.ping()), async {
            let Some((rid, _)) = bound(read_request(&mut from_client)).await else {
                panic!("case={case} peer EOF before request");
            };
            respond_raw_payload(&mut to_server, rid, &payload).await;
        });
        let expected = expected_for(&case, &payload);
        match outcome {
            Err(err) => assert_exact_refusal(&case, &payload, err, expected),
            Ok(()) => panic!("case={case} input={} mutation accepted", hex(&payload)),
        }
    }
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// The single red oracle for non-canonical alternate byte encodings of the
/// response DTO. It enumerates producer-derived per-byte replacements of
/// the Pong seed and asserts that every CHANGED replacement either refuses
/// to decode or decodes to a value DIFFERENT from the seed Pong. A
/// replacement that still decodes to `DbResponse::Pong` is a non-canonical
/// alias the ping would silently accept — this test fails with the case,
/// offset, replacement byte, and full input hex. Pure decode-level oracle:
/// no client peer, no hand-typed MessagePack bytes.
#[test]
fn red_pong_aliases_from_byte_replacements() {
    let seed = rmp_serde::to_vec_named(&DbResponse::Pong).expect("encode Pong seed");
    let mut checked = 0usize;
    for (offset, original) in seed.iter().enumerate() {
        for byte in [0x00u8, 0xff, 0x7f, 0x80] {
            let case = format!("replace_{offset:02x}_with_{byte:02x}");
            if *original == byte {
                continue; // unchanged replacement: not an alias candidate
            }
            let mut payload = seed.clone();
            payload[offset] = byte;
            checked += 1;
            match rmp_serde::from_slice::<DbResponse>(&payload) {
                Err(_) => {} // refuses to decode: fine
                Ok(decoded) => {
                    assert!(
                        !matches!(decoded, DbResponse::Pong),
                        "RED ORACLE: alternate encoding still decodes to Pong \
                         case={case} offset={offset} replacement={byte:02x} input={}",
                        hex(&payload)
                    );
                }
            }
        }
    }
    assert!(
        checked > 0,
        "the producer seed must yield changed replacements"
    );
}

/// Prefix truncation on the WIRE (the frame announces its full length but
/// the peer stops early and drops the write side): the typed surface is the
/// connection close, and the pending ping must observe it — never hang.
#[tokio::test]
async fn truncated_frame_resolves_as_typed_close() {
    let Peer {
        client,
        mut to_server,
        mut from_client,
    } = peer().await;
    let seed = rmp_serde::to_vec_named(&DbResponse::Pong).expect("encode Pong seed");
    let (outcome, ()) = tokio::join!(bound(client.ping()), async {
        let Some((rid, _)) = bound(read_request(&mut from_client)).await else {
            panic!("peer hit EOF before the ping request arrived");
        };
        // Build the REAL framed bytes of a server-faithful ok envelope —
        // the exact `[u32_be length][payload]` layout `write_frame`
        // emits — then write only a PREFIX of that frame raw and drop
        // the write half. The announced length still covers the FULL
        // body, so this is a true EOF mid-body, not a re-encoded short
        // payload.
        let envelope = ResponseEnvelope::ok(rid, seed);
        let payload = envelope.to_msgpack().expect("encode envelope");
        let mut frame = Vec::new();
        write_frame(&mut frame, &payload)
            .await
            .expect("write real transport frame");
        assert!(
            frame.len() > 4 + 1,
            "the frame must have a body long enough to truncate mid-body"
        );
        let cut = frame.len() - 1;
        to_server
            .write_all(&frame[..cut])
            .await
            .expect("write frame prefix");
        drop(to_server); // EOF mid-body on the server→client half
    });
    let err = outcome.expect_err("a truncated frame must refuse");
    // Production typing (exact, single variant): `read_frame_into` reports
    // a mid-body EOF as `FrameError::Io(UnexpectedEof)`
    // (shamir-transport-tcp framing.rs — `PeerEof` is reserved for EOF at a
    // frame BOUNDARY); `reader_task` maps that to `CloseCause::Io`, and the
    // pending waiter observes exactly
    // `ClientError::ConnectionClosed(CloseCause::Io(_))`.
    match err {
        ClientError::ConnectionClosed(CloseCause::Io(_)) => {}
        other => panic!("expected ConnectionClosed(CloseCause::Io(_)), got {other}"),
    }
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// `roundtrip` decodes the pending payload with
/// `rmp_serde::from_slice(&payload)` (client/api/request.rs:683). rmp-serde
/// 1.3.1 `from_slice` does NOT require full consumption of the input
/// (verified against the vendored registry source, `decode.rs`
/// `from_read_ref`: it deserializes one value and ignores the rest), so a
/// hostile peer can append arbitrary trailing bytes after the canonical
/// Pong and this client still accepts the ping. Expected: a trailing-byte
/// payload must be refused (exact-consumption check); observed today: the
/// trailing bytes are silently ignored and the ping succeeds.
#[tokio::test]
async fn red_trailing_bytes_after_pong_must_be_refused() {
    let Peer {
        client,
        mut to_server,
        mut from_client,
    } = peer().await;
    let mut payload = rmp_serde::to_vec_named(&DbResponse::Pong).expect("encode Pong seed");
    // Hostile trailing bytes are a REPEAT of the producer seed itself —
    // derived, never hand-typed wire bytes.
    payload.extend_from_slice(&rmp_serde::to_vec_named(&DbResponse::Pong).expect("re-encode seed"));
    let (outcome, ()) = tokio::join!(bound(client.ping()), async {
        let Some((rid, _)) = bound(read_request(&mut from_client)).await else {
            panic!("peer hit EOF before the ping request arrived");
        };
        respond_raw_payload(&mut to_server, rid, &payload).await;
    });
    match outcome {
        Err(err) => {
            // The fixed-consumption refusal would be the exact Decode arm
            // (rmp-serde's decode error via `#[from]`); the red oracle only
            // reaches this arm once that defect is fixed.
            match err {
                ClientError::Decode(_) => {}
                other => panic!(
                    "trailing_bytes expected ClientError::Decode, input={} got {other}",
                    hex(&payload)
                ),
            }
        }
        Ok(()) => panic!(
            "RED ORACLE FIRED (defect present): trailing bytes input={} accepted by ping",
            hex(&payload)
        ),
    }
}

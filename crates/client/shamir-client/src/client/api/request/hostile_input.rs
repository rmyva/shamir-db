//! Hostile-input duplex peer tests for the public [`Client::ping`] roundtrip
//! (`client/api/request.rs` `ping` → `roundtrip` → the named-response decode
//! at `request.rs:683`).
//!
//! Every wire seed here is PRODUCER-encoded: the peer builds a real
//! `DbResponse` and serializes it with the numeric `wire_encode`, then the
//! frame is wrapped in a typed `ResponseEnvelope` exactly like the
//! server-faithful migration harness does. Nothing is hand-typed.
//!
//! Oracles are explicit: an accepted control, or a TYPED refusal
//! (`ClientError` variant + exact diagnostic), or a changed decoded value —
//! never a panic, never an unbounded wait (every await is bounded).
//! Module path: child of `client::api::request`, so the module stays
//! private and production semantics are untouched.

use std::fmt::Write as _;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_transport_tcp::framing::write_frame;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::oneshot;

use crate::client::api::codec;
use crate::client::{HookPoint, LifecycleHooks};
use crate::error::{ClientError, CloseCause};
use crate::tests::schema_migration::harness::{bound, client_on, read_request};

/// The production reply decode, reduced to the response value.
fn decode_db_response_strict(bytes: &[u8]) -> Result<DbResponse, ClientError> {
    codec::decode_db_response(bytes)
}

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
    let payload = wire_encode(response).expect("encode DbResponse");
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
/// exactly the way production derives it: `decode_db_response_strict`
/// (`error.rs` strict decode used by `request.rs` roundtrip) followed by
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
    let decoded = match decode_db_response_strict(input) {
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
                    ..
                },
                ClientError::Db { code, message, .. },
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
                    ..
                },
                ClientError::AsOfVisibilityTimeout {
                    code,
                    message,
                    requested,
                    visible_through,
                    blocking_version,
                    ..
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
                ClientError::AsOfBelowHistoryFloor {
                    message: expected_message,
                },
                ClientError::AsOfBelowHistoryFloor { message },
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
                fault: Box::new(shamir_query_types::wire::WireFault::code(
                    shamir_query_types::wire::WireFaultCode::Internal,
                )),
            },
        )
        .await;
    });
    let err = first.expect_err("a typed Error must refuse the ping");
    // The generic fault routes through the `ClientError::Db` arm with the
    // locally rendered stable code — never `Protocol`.
    match err {
        ClientError::Db { code, message, .. } => {
            assert_eq!(code, "internal");
            assert_eq!(message, "an internal server error occurred (internal)");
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
/// `decode_db_response_strict::<DbResponse>` + `visibility::map_response` +
/// the ping's Pong check (see [`Expected`]) — a mutation either fails to
/// decode (`Decode`), decodes to a different named variant (`expected
/// Pong response`), or decodes to an `Error` whose mapped caller variant
/// must be reproduced exactly.
#[tokio::test]
async fn mutated_pong_payloads_are_typed_refusals() {
    let seed = wire_encode(&DbResponse::Pong).expect("encode Pong seed");
    let mut mutations: Vec<(String, Vec<u8>)> = Vec::new();
    // Every proper prefix (including the empty payload).
    for end in 0..seed.len() {
        mutations.push((format!("prefix_{end}"), seed[..end].to_vec()));
    }
    // Byte replacements at the actual offsets, skipping BOTH unchanged
    // replacements and replacements that still decode to the canonical
    // Pong (alternate encodings are the dedicated alias oracle's concern).
    for (offset, original) in seed.iter().enumerate() {
        for byte in [0x00u8, 0xff, 0x7f, 0x80] {
            if *original == byte {
                continue; // unchanged replacement: skip
            }
            let mut payload = seed.clone();
            payload[offset] = byte;
            if matches!(decode_db_response_strict(&payload), Ok(DbResponse::Pong)) {
                continue; // Pong alias (canonical Pong only now): excluded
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

/// Alternate encodings of the response DTO's discriminator, enumerated as
/// producer-derived per-byte replacements of the Pong/Error seeds: every
/// CHANGED replacement must either refuse to decode or decode to a value
/// DIFFERENT from the seed Pong — the helper must never silently accept a
/// byte mutation that still decodes to `DbResponse::Pong`. The named-kind
/// alias `{kind: "Pong"}` is exercised with a PRODUCER-serialized mirror
/// struct: the numeric contract (field-id wire §A) defines the
/// discriminator as an unsigned id, so the strict helper refuses the
/// retired string tag (`ClientError::Decode`). The canonical producer Pong
/// remains the acceptance control. Pure decode-level oracle: no client
/// peer, no hand-typed MessagePack bytes.
#[test]
fn pong_aliases_from_byte_replacements_are_narrowly_refused() {
    // Control: the canonical producer Pong is accepted by the helper.
    let seed = wire_encode(&DbResponse::Pong).expect("encode Pong seed");
    assert!(
        matches!(decode_db_response_strict(&seed), Ok(DbResponse::Pong)),
        "canonical producer Pong must decode"
    );

    // Per-byte replacement enumeration over a multi-byte producer frame
    // (the canonical Error seed; the oracle only forbids silent `Pong`).
    let error_seed = wire_encode(&DbResponse::Error {
        fault: Box::new(shamir_query_types::wire::WireFault::code(
            shamir_query_types::wire::WireFaultCode::Validation,
        )),
    })
    .expect("encode Error seed");
    assert!(
        matches!(
            decode_db_response_strict(&error_seed),
            Ok(DbResponse::Error { .. })
        ),
        "canonical producer Error must decode"
    );
    let mut checked = 0usize;
    for seed_frame in [&seed, &error_seed] {
        for (offset, original) in seed_frame.iter().enumerate() {
            for byte in [0x00u8, 0xff, 0x7f, 0x80] {
                let case = format!("replace_{offset:02x}_with_{byte:02x}");
                if *original == byte {
                    continue; // unchanged replacement: not an alias candidate
                }
                let mut payload = seed_frame.clone();
                payload[offset] = byte;
                checked += 1;
                match decode_db_response_strict(&payload) {
                    Err(_) => {} // refuses to decode: fine
                    Ok(decoded) => {
                        assert!(
                            !matches!(decoded, DbResponse::Pong),
                            "alternate encoding still decodes to Pong \
                             case={case} offset={offset} replacement={byte:02x} input={}",
                            hex(&payload)
                        );
                    }
                }
            }
        }
    }
    assert!(
        checked > 0,
        "the producer seed must yield changed replacements"
    );

    // Named-kind alias: producer-serialized `{kind: "Pong"}` map (the map
    // value is the serde Serialize mirror of the out-of-contract frame, so
    // the wire bytes come from a real serializer, never hand-assembled).
    // §14 removed the named surface: the strict reader must refuse the
    // retired string discriminator.
    let alias = rmp_serde::to_vec(&rmpv::Value::Map(vec![(
        rmpv::Value::String("kind".into()),
        rmpv::Value::String("Pong".into()),
    )]))
    .expect("serialize named-kind mirror");
    match decode_db_response_strict(&alias) {
        Err(ClientError::Decode(_)) => {}
        other => panic!(
            "named kind tag must refuse as ClientError::Decode, got {other:?} input={}",
            hex(&alias)
        ),
    }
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
    let seed = wire_encode(&DbResponse::Pong).expect("encode Pong seed");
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
        ClientError::ConnectionClosed(CloseCause::Io(_), _) => {}
        other => panic!("expected ConnectionClosed(CloseCause::Io(_)), got {other}"),
    }
}

/// `roundtrip` decodes the pending payload strictly
/// (`decode_db_response_strict`, client/api/request.rs): one value and the input
/// MUST be fully consumed, so a hostile peer appending arbitrary
/// trailing bytes after the canonical Pong is refused as
/// `ClientError::Decode`.
#[tokio::test]
async fn trailing_bytes_after_pong_are_refused() {
    let Peer {
        client,
        mut to_server,
        mut from_client,
    } = peer().await;
    let mut payload = wire_encode(&DbResponse::Pong).expect("encode Pong seed");
    // Hostile trailing bytes are a REPEAT of the producer seed itself —
    // derived, never hand-typed wire bytes.
    payload.extend_from_slice(&wire_encode(&DbResponse::Pong).expect("re-encode seed"));
    let (outcome, ()) = tokio::join!(bound(client.ping()), async {
        let Some((rid, _)) = bound(read_request(&mut from_client)).await else {
            panic!("peer hit EOF before the ping request arrived");
        };
        respond_raw_payload(&mut to_server, rid, &payload).await;
    });
    match outcome {
        Err(err) => {
            // The strict-consumption refusal is the exact Decode arm
            // (rmp-serde's decode error via `#[from]`).
            match err {
                ClientError::Decode(_) => {}
                other => panic!(
                    "trailing_bytes expected ClientError::Decode, input={} got {other}",
                    hex(&payload)
                ),
            }
        }
        Ok(()) => panic!(
            "trailing bytes input={} must be refused by ping",
            hex(&payload)
        ),
    }
}

/// Test-only write sink that stays pending until `release` fires, then
/// fails with `BrokenPipe` — a deterministic send-phase failure.
struct FailingWriter {
    release: Option<oneshot::Receiver<()>>,
}

impl tokio::io::AsyncWrite for FailingWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        _buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let poll_result = match self.release.as_mut() {
            Some(rx) => Pin::new(rx).poll(cx),
            None => return Poll::Ready(Err(io::Error::from(io::ErrorKind::BrokenPipe))),
        };
        match poll_result {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(())) | Poll::Ready(Err(_)) => {
                self.release.take();
                Poll::Ready(Err(io::Error::from(io::ErrorKind::BrokenPipe)))
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Regression for the send-error branch (`request.rs:667-673`): the peer
/// delivers a VALID ResponseEnvelope for rid=1 BEFORE the client write
/// fails, so the reader has already dispatched it and the pending entry is
/// gone; the branch's `removed.is_none()` arm must then decode the already
/// delivered payload at `request.rs:670`. The deterministic failing-writer +
/// response-pre-dispatch setup is shared by `run_send_error_case`, which the
/// test runs twice: once with a clean producer-encoded Pong (must still be
/// accepted) and once with the same bytes plus one appended hostile byte, so
/// the decode refuses with the exact `ClientError::Decode`.
///
/// One deterministic send-error run: identical failing-writer +
/// response-pre-dispatch setup, parameterized only by the delivered payload.
/// The HookPoint synchronization guarantees the reader has dispatched the
/// response before the writer's BrokenPipe fires, so each invocation
/// exercises the `removed.is_none()` arm at `request.rs:670`.
async fn run_send_error_case(payload: &[u8]) -> Result<(), ClientError> {
    let (reader_hook, mut reader_reached, reader_release) = HookPoint::new();
    let (reg_hook, mut reg_reached, reg_release) = HookPoint::new();
    let hooks = LifecycleHooks {
        reader_before_shutdown: Some(reader_hook),
        after_register: Some(reg_hook),
        ..Default::default()
    };
    let (mut s2c_server, client_reader) = tokio::io::duplex(64 * 1024);
    let (writer_release_tx, writer_release_rx) = oneshot::channel();
    let client = crate::Client::for_test(
        client_reader,
        FailingWriter {
            release: Some(writer_release_rx),
        },
        hooks,
    );

    let outcome = {
        let mut ping = std::pin::pin!(client.ping());
        tokio::select! {
            r = &mut ping => panic!("ping resolved before the writer was armed: {r:?}"),
            _ = &mut reg_reached => {}
        }

        bound(respond_raw_payload(&mut s2c_server, Some(1), payload)).await;
        drop(s2c_server);
        (&mut reader_reached)
            .await
            .expect("reader dispatched the response and parked pre-shutdown");

        writer_release_tx.send(()).expect("arm the failing writer");
        reg_release.send(()).expect("release after_register");

        bound(ping).await
    };
    reader_release.send(()).expect("release reader hook");
    drop(client);
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_error_after_dispatched_response_decodes_delivered_payload() {
    // Site 1: the unchanged, producer-encoded Pong must still be ACCEPTED
    // through the same `removed.is_none()` decode path.
    let clean = wire_encode(&DbResponse::Pong).expect("encode Pong seed");
    match run_send_error_case(&clean).await {
        Ok(()) => {}
        other => panic!("clean Pong through removed.is_none() must be Ok(()), got {other:?}"),
    }

    // Site 2: the same producer bytes plus exactly one hostile trailing
    // byte must be refused with the exact `ClientError::Decode`.
    let mut payload = wire_encode(&DbResponse::Pong).expect("encode Pong seed");
    payload.push(0xc0); // one hostile trailing byte: msgpack nil
    match run_send_error_case(&payload).await {
        Err(ClientError::Decode(_)) => {}
        other => panic!(
            "expected exact ClientError::Decode from request.rs:670 via the \
             removed.is_none() arm, got {other:?} input={}",
            hex(&payload)
        ),
    }
}

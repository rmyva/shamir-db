//! Numeric body-codec E2E legs over the NATIVE transports (decode point
//! N): plain loopback TCP and the native WebSocket listener.
//!
//! Two layers per transport:
//!
//! - TYPED public-client legs: numeric public clients are exercised against
//!   numeric-only endpoints; named DB operations are refused separately.
//! - RAW-SERVER wire legs (`native_wire.rs` + the `raw_*` tests here):
//!   a raw socket drives the real server's native decode point by hand
//!   (SCRAM handshake via the public `shamir_connect::client::handshake`
//!   API, then length-prefixed `RequestEnvelope` frames), so the exact
//!   request body bytes and the exact reply envelope bytes are asserted.
//!   That is raw-server wire coverage, distinct from the public-client
//!   wire proof: the public client can only prove that IT decodes the
//!   reply, not which bytes crossed the socket.
//!
//! A failing leg is a real finding: no weakened assertions, no ignores,
//! no retries (the fixture's fjall-`Locked` boot retry is the only one).

use std::time::Duration;

use shamir_client::{BodyCodec, Client};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::DbResponse;
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec as SniffCodec};
use shamir_query_types::wire::WireFaultCode;
use shamir_test_diag::FlakeGuard;

use crate::numeric::native_wire::RawNative;

use crate::common::{
    boot, create_db_and_items, expected_full_row, full_row, options, roundtrip_batch,
    INVALID_NUMERIC, NAMED_PING, NUM_PING, NUM_PONG, UNCLASSIFIABLE,
};

/// Bound for every typed-client await (reply wait, close) in this module.
const AWAIT: Duration = Duration::from_secs(60);

async fn close(client: Client, guard: &FlakeGuard, phase: &str) {
    guard.mark(phase);
    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("client close timeout");
}

/// Run one real batch on each codec and compare the FULL returned rows
/// as whole typed `QueryValue`s — see [`crate::common::full_row`] (which
/// itself asserts the exact field set and the expected values once) and
/// [`crate::common::expected_full_row`]. This helper adds the
/// numeric-vs-named whole-row equality and the equality with the
/// expected typed row.
async fn batch_equality(numeric: &Client, named: &Client, guard: &FlakeGuard, db: (&str, &str)) {
    let numeric_resp = tokio::time::timeout(AWAIT, numeric.execute(db.0, roundtrip_batch()))
        .await
        .expect("numeric batch timeout")
        .expect("numeric round-trip batch");
    guard.mark("numeric batch done");
    let named_resp = tokio::time::timeout(AWAIT, named.execute(db.1, roundtrip_batch()))
        .await
        .expect("named batch timeout")
        .expect("named round-trip batch");
    guard.mark("named batch done");
    let numeric_row = full_row(&numeric_resp);
    let named_row = full_row(&named_resp);
    assert_eq!(
        numeric_row, named_row,
        "numeric rows equal named rows (whole typed row)"
    );
    assert_eq!(
        numeric_row,
        expected_full_row(),
        "full row is exactly the expected k/marker/n row"
    );
    guard.mark("full rows compared");
}

/// Bound the server shutdown await like every other await in this module.
async fn shutdown(matrix: crate::common::Matrix, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
    guard.mark("shutdown done");
}

// --- raw wire helpers shared by both transports -----------------------------

/// Assert one raw native response envelope for request id and body.
fn assert_ping_envelope(rid: u8, body: &[u8], reply_envelope: &[u8]) {
    assert!(body.len() < 256, "test bodies stay in bin8 range");
    let mut expected = vec![0x93, 0x01, rid, 0xc4, body.len() as u8];
    expected.extend_from_slice(body);
    assert_eq!(
        reply_envelope, expected,
        "numeric response envelope for rid {rid}"
    );
    assert_eq!(
        reply_envelope.len(),
        5 + body.len(),
        "envelope length recount"
    );
}

/// Assert one raw native reply body: the strict-invalid numeric root
/// gets a numeric `DbResponse::Error` (`invalid_request`, strict-decode
/// diagnostic); the unclassifiable body gets the numeric `invalid_request`
/// refusal `numeric request required`.
fn assert_numeric_error_envelope(rid: u8, body: &[u8], bytes: &[u8]) {
    assert!(body.len() < 256, "test body stays in bin8 range");
    let mut expected = vec![0x93, 0x01, rid, 0xc4, body.len() as u8];
    expected.extend_from_slice(body);
    assert_eq!(
        bytes, expected,
        "numeric refusal response envelope for rid {rid}"
    );
}

fn assert_named_request_refusal(res: &[u8]) {
    assert_eq!(sniff_root(res), Ok(SniffCodec::Numeric));
    let decoded = wire_decode::<DbResponse>(res).expect("numeric refusal decodes strictly");
    match decoded {
        DbResponse::Error { fault } => {
            assert_eq!(fault.code, WireFaultCode::InvalidRequest);
        }
        other => panic!("expected Error, got {other:?}"),
    }
}

fn assert_refusal_body(request: &[u8], res: &[u8]) {
    if request == INVALID_NUMERIC {
        assert_eq!(
            sniff_root(res),
            Ok(SniffCodec::Numeric),
            "strict-invalid numeric refusal is numeric-coded"
        );
        let decoded = wire_decode::<DbResponse>(res).expect("numeric refusal decodes strictly");
        match decoded {
            DbResponse::Error { fault } => {
                assert_eq!(fault.code, WireFaultCode::InvalidRequest);
            }
            other => panic!("expected Error, got {other:?}"),
        }
    } else {
        assert_eq!(request, UNCLASSIFIABLE);
        assert_named_request_refusal(res);
    }
}

// --- plain loopback TCP ------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_plain_tcp_ping_with_named_control_and_batch_equality() {
    let guard = FlakeGuard::new("numeric plain tcp public-client leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let numeric = tokio::time::timeout(
        AWAIT,
        Client::connect_plain_with_body_codec(
            options(matrix.plain).with_body_codec(BodyCodec::Numeric),
        ),
    )
    .await
    .expect("numeric plain connect timeout")
    .expect("numeric plain connect");
    let named = tokio::time::timeout(AWAIT, Client::connect_plain(options(matrix.plain)))
        .await
        .expect("named plain connect timeout")
        .expect("named plain connect");
    guard.mark("clients connected");

    // (i) numeric Ping decodes through the sniffing entry; (ii) the
    // named control stays byte-identical in behaviour.
    tokio::time::timeout(AWAIT, numeric.ping())
        .await
        .expect("numeric ping timeout")
        .expect("numeric ping decodes");
    guard.mark("numeric ping done");
    tokio::time::timeout(AWAIT, named.ping())
        .await
        .expect("named ping timeout")
        .expect("named ping control");
    guard.mark("named ping done");

    // DDL through the fixture's shared setup helper (create db + repo +
    // items table, NO extra seed row — the batch below must see exactly
    // one row), time-bounded like every other await here.
    tokio::time::timeout(AWAIT, create_db_and_items(&numeric, "num_plain"))
        .await
        .expect("numeric ddl timeout");
    guard.mark("numeric exercise done");
    tokio::time::timeout(AWAIT, create_db_and_items(&named, "named_plain"))
        .await
        .expect("named ddl timeout");
    guard.mark("named exercise done");
    batch_equality(&numeric, &named, &guard, ("num_plain", "named_plain")).await;

    close(numeric, &guard, "closing numeric client").await;
    close(named, &guard, "closing named client").await;
    shutdown(matrix, &guard).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_native_ws_ping_with_named_control_and_batch_equality() {
    let guard = FlakeGuard::new("numeric native ws public-client leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let numeric = tokio::time::timeout(
        AWAIT,
        Client::connect_ws_with_body_codec(options(matrix.ws).with_body_codec(BodyCodec::Numeric)),
    )
    .await
    .expect("numeric ws connect timeout")
    .expect("numeric ws connect");
    let named = tokio::time::timeout(AWAIT, Client::connect_ws(options(matrix.ws)))
        .await
        .expect("named ws connect timeout")
        .expect("named ws connect");
    guard.mark("clients connected");

    tokio::time::timeout(AWAIT, numeric.ping())
        .await
        .expect("numeric ping timeout")
        .expect("numeric ping decodes");
    guard.mark("numeric ping done");
    tokio::time::timeout(AWAIT, named.ping())
        .await
        .expect("named ping timeout")
        .expect("named ping control");
    guard.mark("named ping done");

    tokio::time::timeout(AWAIT, create_db_and_items(&numeric, "num_ws"))
        .await
        .expect("numeric ddl timeout");
    guard.mark("numeric exercise done");
    tokio::time::timeout(AWAIT, create_db_and_items(&named, "named_ws"))
        .await
        .expect("named ddl timeout");
    guard.mark("named exercise done");
    batch_equality(&numeric, &named, &guard, ("num_ws", "named_ws")).await;

    close(numeric, &guard, "closing numeric client").await;
    close(named, &guard, "closing named client").await;
    shutdown(matrix, &guard).await;
}

// --- raw-server wire legs ----------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_plain_tcp_native_wire_ping_pong_and_refusals_byte_exact() {
    let guard = FlakeGuard::new("numeric plain tcp raw wire leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect + SCRAM handshake");
        // (i) numeric Ping: the request body is the single byte 0x00 on
        // the wire (the raw client writes exactly this); the reply
        // envelope carries the numeric Pong.
        let ping_envelope = raw.request(1, NUM_PING).expect("numeric ping reply");
        assert_ping_envelope(1, &[0x00], &ping_envelope.res_envelope_bytes);
        assert_eq!(ping_envelope.res, &[0x00], "numeric Pong body");
        // (ii) named control: a named Ping is refused in the numeric-only
        // server with the numeric error envelope.
        let named_ping = raw.request(2, NAMED_PING).expect("named refusal");
        assert_numeric_error_envelope(2, &named_ping.res, &named_ping.res_envelope_bytes);
        assert_named_request_refusal(&named_ping.res);

        // (iv) refusals in both directions of the codec split.
        let invalid = raw
            .request(3, INVALID_NUMERIC)
            .expect("invalid numeric reply");
        assert_refusal_body(INVALID_NUMERIC, &invalid.res);
        let unclassifiable = raw
            .request(4, UNCLASSIFIABLE)
            .expect("unclassifiable reply");
        assert_refusal_body(UNCLASSIFIABLE, &unclassifiable.res);
        let after = raw
            .request(5, NUM_PING)
            .expect("numeric ping after refusals");
        assert_eq!(after.res, NUM_PONG);
        raw.close();
    });
    // Explicit bounded wait for the whole raw reply sequence.
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw plain wire leg timeout")
        .expect("raw plain wire leg panicked");
    guard.mark("raw wire assertions done");
    shutdown(matrix, &guard).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_native_ws_wire_ping_pong_and_refusals_byte_exact() {
    let guard = FlakeGuard::new("numeric native ws raw wire leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let ws = matrix.ws;

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_ws_tls(ws)
            .expect("raw native ws connect + TLS + upgrade + SCRAM handshake");
        let ping_envelope = raw.request(1, NUM_PING).expect("numeric ping reply");
        assert_ping_envelope(1, &[0x00], &ping_envelope.res_envelope_bytes);
        assert_eq!(ping_envelope.res, &[0x00], "numeric Pong body");
        let named_ping = raw.request(2, NAMED_PING).expect("named refusal");
        assert_numeric_error_envelope(2, &named_ping.res, &named_ping.res_envelope_bytes);
        assert_named_request_refusal(&named_ping.res);
        let invalid = raw
            .request(3, INVALID_NUMERIC)
            .expect("invalid numeric reply");
        assert_refusal_body(INVALID_NUMERIC, &invalid.res);
        let unclassifiable = raw
            .request(4, UNCLASSIFIABLE)
            .expect("unclassifiable reply");
        assert_refusal_body(UNCLASSIFIABLE, &unclassifiable.res);
        let after = raw
            .request(5, NUM_PING)
            .expect("numeric ping after refusals");
        assert_eq!(after.res, NUM_PONG);
        raw.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw native ws wire leg timeout")
        .expect("raw native ws wire leg panicked");
    guard.mark("raw wire assertions done");
    shutdown(matrix, &guard).await;
}

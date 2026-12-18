//! Numeric body-codec legs over TOKEN REST (decode point R), kept as a
//! descendant of `token` so the private token fixture stays private
//! (`matrix/token/mod.rs` is byte-identical to base; no visibility is
//! widened).
//!
//! Coverage distinction: the raw HTTP POST below is RAW-SERVER wire
//! proof — the request body on the wire is exactly the bytes this test
//! chooses, and the reply body bytes are asserted. The public-client
//! batch leg is PUBLIC-CLIENT coverage; note `TokenHttpClient::ping()`
//! is GET `/ping` and is therefore NOT wire proof for the POST body —
//! only the raw POST below proves the POST path.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::{BodyCodec, TokenHttpClient, TokenHttpOptions};
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::db_message::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec as SniffCodec};
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::TableRef;
use shamir_test_diag::FlakeGuard;

use crate::common::{
    expected_full_row, full_row, roundtrip_batch, seed_numeric_key_batch, INVALID_NUMERIC,
    NUM_PING, NUM_PONG,
};
use crate::token::common::{boot, TokenFixture};

/// Bound for every typed-client await in this module.
const AWAIT: Duration = Duration::from_secs(60);

/// POST one raw numeric body to `/shamir/v1/request` and return `(status, body)`.
/// This is the byte tap for the numeric REST decode point.
async fn raw_rest_post(addr: SocketAddr, token: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let head = format!(
        "POST /shamir/v1/request HTTP/1.1\r\n\
         Host: localhost\r\n\
         Authorization: Bearer {token}\r\n\
         Content-Type: application/msgpack\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );
    raw_round_trip(addr, &head, body).await
}

async fn raw_round_trip(addr: SocketAddr, head: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let mut stream = tokio::time::timeout(AWAIT, TcpStream::connect(addr))
        .await
        .expect("raw REST connect timeout")
        .expect("raw REST connect");
    let raw = tokio::time::timeout(AWAIT, async {
        stream
            .write_all(head.as_bytes())
            .await
            .expect("write request head");
        stream.write_all(body).await.expect("write request body");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.expect("read response");
        raw
    })
    .await
    .expect("raw REST round trip timeout");
    parse_response(raw)
}

fn parse_response(raw: Vec<u8>) -> (u16, Vec<u8>) {
    let split = b"\r\n\r\n";
    let pos = raw
        .windows(split.len())
        .position(|window| window == split)
        .expect("HTTP head terminator");
    let head = String::from_utf8_lossy(&raw[..pos]).to_string();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("HTTP status line");
    (status, raw[pos + split.len()..].to_vec())
}

async fn numeric_client(fixture: &TokenFixture, token: &str) -> TokenHttpClient {
    let token = shamir_client::ApiToken::new(token).expect("well-formed token");
    let options =
        TokenHttpOptions::new(fixture.plain_endpoint(), token).with_body_codec(BodyCodec::Numeric);
    tokio::time::timeout(AWAIT, TokenHttpClient::connect(options))
        .await
        .expect("numeric REST connect timeout")
        .expect("numeric REST connect")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_numeric_ping_reaches_the_wire_as_numeric_and_replies_numeric_bytes() {
    let guard = FlakeGuard::new("numeric token rest raw wire leg");
    let fixture = boot().await;
    guard.mark("boot done");

    // (i) numeric Ping: the single byte 0x00 on the wire, the numeric
    // Pong (0x00) back.
    let (status, body) = raw_rest_post(fixture.plain, &fixture.read_write, NUM_PING).await;
    assert_eq!(status, 200, "numeric ping accepted");
    assert_eq!(body, NUM_PONG, "reply is the single numeric Pong byte");
    guard.mark("numeric ping done");

    shutdown(fixture, &guard).await;
}

/// TYPED public-client ping through numeric codec returns Pong.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_typed_ping_controls_return_pong_under_numeric_codec() {
    let guard = FlakeGuard::new("numeric token rest typed ping controls");
    let fixture = boot().await;
    guard.mark("boot done");
    let numeric = numeric_client(&fixture, &fixture.read_write).await;
    guard.mark("client connected");

    let pong = tokio::time::timeout(AWAIT, numeric.request(&DbRequest::Ping))
        .await
        .expect("numeric typed ping timeout")
        .expect("numeric typed ping request");
    assert!(
        matches!(pong, DbResponse::Pong),
        "numeric codec returns typed Pong, got {pong:?}"
    );
    guard.mark("numeric typed ping done");
    tokio::time::timeout(AWAIT, numeric.close())
        .await
        .expect("numeric close timeout");
    shutdown(fixture, &guard).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_numeric_public_client_batch_matches_itself() {
    let guard = FlakeGuard::new("numeric token rest public-client leg");
    let fixture = boot().await;
    guard.mark("boot done");
    let numeric = numeric_client(&fixture, &fixture.read_write).await;
    guard.mark("client connected");

    // A numeric seed marker makes the write observable; read the resulting
    // complete row through the same numeric client.
    tokio::time::timeout(AWAIT, numeric.execute("default", seed_numeric_key_batch()))
        .await
        .expect("seed batch timeout")
        .expect("seed batch");
    guard.mark("seed row written");

    // The same batch produces the exact expected full row.
    let numeric_row = full_row(
        &tokio::time::timeout(AWAIT, numeric.execute("default", roundtrip_batch()))
            .await
            .expect("numeric batch timeout")
            .expect("numeric batch"),
    );
    assert_eq!(numeric_row, expected_full_row(), "full typed numeric row");
    guard.mark("full row compared");

    tokio::time::timeout(AWAIT, numeric.close())
        .await
        .expect("numeric close timeout");
    shutdown(fixture, &guard).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_strict_invalid_numeric_body_is_400_in_the_numeric_codec() {
    let guard = FlakeGuard::new("numeric token rest strict-invalid leg");
    let fixture = boot().await;
    guard.mark("boot done");
    // (iv) strict-invalid numeric root {99: nil}: HTTP 400, and the
    // error body is written in the codec of the failed path (numeric).
    let (status, body) = raw_rest_post(fixture.plain, &fixture.read_write, INVALID_NUMERIC).await;
    assert_eq!(status, 400, "strict-invalid numeric body is a bad request");
    assert_eq!(
        sniff_root(&body),
        Ok(SniffCodec::Numeric),
        "error body is numeric-classified"
    );
    let decoded = wire_decode::<DbResponse>(&body).expect("numeric error body decodes strictly");
    match decoded {
        DbResponse::Error { fault } => {
            assert_eq!(fault.code, WireFaultCode::InvalidRequest);
        }
        other => panic!("expected Error, got {other:?}"),
    }
    guard.mark("refusal asserted");
    shutdown(fixture, &guard).await;
}

/// Bound the fixture shutdown await like every other server await in
/// this module.
async fn shutdown(fixture: TokenFixture, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, fixture.shutdown())
        .await
        .expect("fixture shutdown timeout");
    guard.mark("shutdown done");
}

// --- Numeric REST subscription refusal --------------------------------------
//
// Each refusal is verified as a numeric response and the mixed write must
// leave no side effect.
/// Bounded hex dump for failure diagnostics (at most `max` bytes).
fn hex_bounded(bytes: &[u8], max: usize) -> String {
    let shown = &bytes[..bytes.len().min(max)];
    let mut hexes: Vec<String> = shown.iter().map(|byte| format!("{byte:02x}")).collect();
    if bytes.len() > shown.len() {
        hexes.push(format!("... (+{} bytes)", bytes.len() - shown.len()));
    }
    hexes.join(" ")
}

/// The typed `DbRequest::Execute` for one batch.
fn subscription_execute_request(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch,
    }
}

/// A valid, complete subscribe request on `items` (with snapshot).
fn subscribe_batch() -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(1);
    let sub = Subscribe::table(TableRef::with_repo("main", "items")).with_initial();
    batch.subscribe("sub", sub.build());
    batch.build()
}

/// A batch with one unsubscribe op.
fn unsubscribe_batch(sub_id: u64) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(2);
    batch.unsubscribe("uns", sub_id);
    batch.build()
}

/// A MIXED batch: insert + subscribe (the refusal precedes dispatch).
fn mixed_write_and_subscribe_batch(
    dict: &shamir_client::builder::dict::LocalFieldDictionary,
) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(3);
    // The insert is refused before dispatch (400), so placeholder ids in
    // the dictionary are never consulted by the server.
    let op = insert("items")
        .rows([doc! { "k" => "denied", "marker" => "denied" }])
        .build(dict)
        .expect("insert build");
    batch.insert("ins", op);
    let sub = Subscribe::table(TableRef::with_repo("main", "items"));
    batch.subscribe("sub", sub.build());
    batch.build()
}

/// Numeric-coded body from the production numeric encoder.
fn numeric_request_body(batch: &BatchRequest) -> Vec<u8> {
    wire_encode(&subscription_execute_request(batch.clone())).expect("numeric request body encode")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_numeric_subscribe_and_unsubscribe_posts_are_refused_400() {
    let guard = FlakeGuard::new("rest numeric subscription refusal leg");
    let fixture = boot().await;
    guard.mark("boot done");

    for (label, batch) in [
        ("subscribe", subscribe_batch()),
        ("unsubscribe", unsubscribe_batch(1)),
        (
            "mixed write + subscribe",
            mixed_write_and_subscribe_batch(&fixture.items_dict),
        ),
    ] {
        let request = numeric_request_body(&batch);
        let (status, body) = raw_rest_post(fixture.plain, &fixture.read_write, &request).await;
        assert_eq!(status, 400, "numeric {label} is a bad request over REST");
        assert_eq!(
            sniff_root(&body),
            Ok(SniffCodec::Numeric),
            "numeric {label} refusal is numeric-coded"
        );
        let DbResponse::Error { fault } =
            wire_decode::<DbResponse>(&body).expect("numeric error body decodes")
        else {
            panic!("expected Error, got {}", hex_bounded(&body, 128))
        };
        // The REST gate folds every label refusal (incl. not_supported_over_rest)
        // to the fallback numeric code InvalidRequest.
        assert_eq!(
            fault.code,
            WireFaultCode::InvalidRequest,
            "{label} refusal code"
        );
    }

    // The mixed write landed NOTHING: the table is still empty.
    let numeric = tokio::time::timeout(AWAIT, numeric_client(&fixture, &fixture.read_write))
        .await
        .expect("numeric REST connect timeout");
    let mut read = Batch::new();
    read.id(4);
    read.query(
        "rd",
        shamir_client::builder::Query::from("items")
            .build()
            .expect("query build"),
    );
    let resp = tokio::time::timeout(AWAIT, numeric.execute("default", read.build()))
        .await
        .expect("read timeout")
        .expect("read batch");
    let rd = resp.results.get(&OpSlot(0)).expect("rd result");
    assert!(
        rd.records.is_empty(),
        "the refused mixed write landed no row"
    );
    guard.mark("no side effect asserted");

    let (status, body) = raw_rest_post(fixture.plain, &fixture.read_write, NUM_PING).await;
    assert_eq!(
        status, 200,
        "permitted numeric POST accepted after refusals"
    );
    assert_eq!(body, NUM_PONG, "permitted POST returns numeric Pong");

    tokio::time::timeout(AWAIT, numeric.close())
        .await
        .expect("numeric close timeout");
    shutdown(fixture, &guard).await;
}

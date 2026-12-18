//! Numeric subscription lifecycle over token WebSocket. The captured
//! request is checked against the production numeric encoder.
//!
//! A failing leg is a real finding: no weakened assertions, no ignores,
//! no retries, no sleeps — every wait is an explicit bounded timeout on
//! a real frame or reply.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::dict::LocalFieldDictionary;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::{
    ApiToken, BatchRequest, Client, DbRequest, TokenEndpoint, TokenWsOptions,
    CURRENT_QUERY_LANG_VERSION,
};
use shamir_connect::common::envelope::RequestEnvelope;
use shamir_connect::common::push_envelope::PushKind;
use shamir_connect::server::token::TokenMode;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscription_wire::SubscriptionResultValue;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::TableRef;
use shamir_test_diag::FlakeGuard;

use crate::token::common::{boot, TokenFixture};

/// Bound for every await in this module.
const AWAIT: Duration = Duration::from_secs(60);

// --- relay capture -----------------------------------------------------------

/// Accept one dial on `listener`, relay it to `upstream` byte for byte,
/// capture the FIRST masked client frame's unmasked payload, and then
/// keep both directions copying so the session (including pushes) stays
/// live. The captured payload is delivered on `tx`.
async fn capture_first_frame(
    listener: TcpListener,
    upstream_addr: SocketAddr,
    tx: tokio::sync::oneshot::Sender<Vec<u8>>,
) {
    let (mut client, _) = tokio::time::timeout(AWAIT, listener.accept())
        .await
        .expect("relay accept timeout")
        .expect("relay accept");
    let mut upstream = tokio::time::timeout(AWAIT, TcpStream::connect(upstream_addr))
        .await
        .expect("upstream connect timeout")
        .expect("upstream connect");
    // The WS upgrade head both ways.
    let head = read_http_head(&mut client).await;
    upstream
        .write_all(head.as_bytes())
        .await
        .expect("forward request head");
    let response = read_http_head(&mut upstream).await;
    client
        .write_all(response.as_bytes())
        .await
        .expect("forward response head");
    // The server's BINDING frame must reach the client BEFORE its
    // handshake completes — the client sends its first request only after
    // it has the binding — so forward it before capturing.
    let binding = read_server_frame(&mut upstream).await;
    client
        .write_all(&binding)
        .await
        .expect("forward binding frame");
    // The FIRST client frame (the subscribe request): read it fully,
    // forward the masked bytes untouched, deliver the unmasked payload.
    let captured = read_client_frame(&mut client).await;
    upstream
        .write_all(&captured.masked)
        .await
        .expect("forward captured frame");
    tx.send(captured.payload).expect("capture channel open");
    // Keep the session alive: plain bidirectional copies until the client
    // closes (an I/O error there is the expected teardown, not a bug).
    let (mut client_read, mut client_write) = client.into_split();
    let (mut upstream_read, mut upstream_write) = upstream.into_split();
    let to_upstream = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut client_read, &mut upstream_write).await;
    });
    let to_client = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut upstream_read, &mut client_write).await;
    });
    let _ = tokio::time::timeout(AWAIT, to_upstream).await;
    let _ = tokio::time::timeout(AWAIT, to_client).await;
}

/// Read one UNMASKED server-to-client frame (header, optional extended
/// length, payload) — the binding frame arrives here first.
async fn read_server_frame(stream: &mut TcpStream) -> Vec<u8> {
    let mut header = [0u8; 2];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut header))
        .await
        .expect("server frame header timeout")
        .expect("server frame header");
    assert_eq!(header[0], 0x82, "server frame is FIN + binary");
    assert_eq!(header[1] & 0x80, 0, "server frames are never masked");
    let short = (header[1] & 0x7f) as usize;
    let mut frame = vec![header[0], header[1]];
    let len = match short {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.expect("read len16");
            frame.extend_from_slice(&ext);
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).await.expect("read len64");
            usize::try_from(u64::from_be_bytes(ext)).expect("sane frame length")
        }
        other => other,
    };
    assert!(len <= 16 * 1024 * 1024, "frame exceeds the wire cap");
    let mut payload = vec![0u8; len];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut payload))
        .await
        .expect("server frame payload timeout")
        .expect("server frame payload");
    frame.extend_from_slice(&payload);
    frame
}

struct CapturedFrame {
    /// The masked bytes exactly as the client wrote them (forwarded).
    masked: Vec<u8>,
    /// The unmasked payload (the request envelope).
    payload: Vec<u8>,
}

/// Read one full masked client frame (header, optional extended length,
/// mask, payload) from `stream`.
async fn read_client_frame(stream: &mut TcpStream) -> CapturedFrame {
    let mut header = [0u8; 2];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut header))
        .await
        .expect("frame header timeout")
        .expect("frame header");
    assert_eq!(header[0], 0x82, "client frame is FIN + binary");
    assert_ne!(header[1] & 0x80, 0, "client frame is masked");
    let short = (header[1] & 0x7f) as usize;
    let mut masked = vec![header[0], header[1]];
    let len = match short {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.expect("read len16");
            masked.extend_from_slice(&ext);
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).await.expect("read len64");
            usize::try_from(u64::from_be_bytes(ext)).expect("sane frame length")
        }
        other => other,
    };
    assert!(len <= 16 * 1024 * 1024, "frame exceeds the wire cap");
    let mut mask = [0u8; 4];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut mask))
        .await
        .expect("frame mask timeout")
        .expect("frame mask");
    masked.extend_from_slice(&mask);
    let mut payload = vec![0u8; len];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut payload))
        .await
        .expect("frame payload timeout")
        .expect("frame payload");
    masked.extend_from_slice(&payload);
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[index % 4];
    }
    CapturedFrame { masked, payload }
}

/// Read an HTTP/1.1 head one byte at a time, leaving any bytes after
/// `\r\n\r\n` unread in the TCP stream.
async fn read_http_head(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream.read_exact(&mut byte).await.expect("read head");
        raw.push(byte[0]);
        if raw.len() >= 4 && raw[raw.len() - 4..] == *b"\r\n\r\n" {
            break;
        }
        assert!(raw.len() < 64 * 1024, "runaway HTTP head");
    }
    String::from_utf8_lossy(&raw).to_string()
}

// --- batch builders ----------------------------------------------------------

/// A batch with one subscribe op (with the initial snapshot) on the
/// fixture's `items` table.
fn subscribe_batch(alias: &str) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(1);
    let sub = Subscribe::table(TableRef::with_repo("main", "items")).with_initial();
    batch.subscribe(alias, sub.build());
    batch.build()
}

/// A batch inserting one row whose `k` and `marker` carry `marker`.
/// Textual keys are lowered through the fixture's local field dictionary.
fn insert_batch(marker: &str, dict: &LocalFieldDictionary) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(3);
    let op = insert("items")
        .rows([doc! { "k" => marker, "marker" => marker }])
        .build(dict)
        .expect("insert build");
    batch.insert("ins", op);
    batch.build()
}

/// A batch with one unsubscribe op for a captured id.
fn unsubscribe_batch(alias: &str, sub_id: u64) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(4);
    batch.unsubscribe(alias, sub_id);
    batch.build()
}

/// Reads the granted id from the typed client projection of the numeric reply.
fn grant_sub_from_value(resp: &shamir_client::BatchResponse, _alias: &str) -> u64 {
    let result = resp
        .results
        .get(&OpSlot(0))
        .expect("subscribe alias result");
    let Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant))) = &result.value
    else {
        panic!(
            "subscribe alias carries a typed grant, got {:?}",
            result.value
        )
    };
    assert!(grant.subscription_grant, "grant marker is true");
    assert_eq!(grant.sources_count, 1, "sources_count");
    grant.sub.expect("granted sub id")
}

/// Bound the fixture shutdown await like every other server await here.
async fn shutdown(fixture: TokenFixture, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, fixture.shutdown())
        .await
        .expect("fixture shutdown timeout");
    guard.mark("shutdown done");
}

// --- the leg -----------------------------------------------------------------

/// Numeric subscribe succeeds; pin request bytes and verify the pushed
/// snapshot, live event, unsubscribe echo, and healthy session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn token_ws_numeric_subscription_lifecycle_with_pinned_request_bytes() {
    let guard = FlakeGuard::new("token ws numeric subscription leg");
    let fixture = tokio::time::timeout(AWAIT, boot())
        .await
        .expect("fixture boot timeout");
    guard.mark("fixture booted");

    let ws_token = tokio::time::timeout(
        AWAIT,
        fixture.issue_ws("sub-ws", TokenMode::ReadWrite, 3600),
    )
    .await
    .expect("issue ws token timeout");
    let writer_token = tokio::time::timeout(
        AWAIT,
        fixture.issue_ws("sub-ws-writer", TokenMode::ReadWrite, 3600),
    )
    .await
    .expect("issue writer token timeout");
    guard.mark("tokens issued");

    // Relay in front of the plain listener: the public client's first
    // masked frame (the subscribe request) is captured and forwarded.
    let listener = tokio::time::timeout(AWAIT, TcpListener::bind("127.0.0.1:0"))
        .await
        .expect("relay bind timeout")
        .expect("relay bind");
    let relay_addr = listener.local_addr().expect("relay address");
    let (tx, rx) = tokio::sync::oneshot::channel();
    let relay = tokio::spawn(capture_first_frame(listener, fixture.plain, tx));

    let client = tokio::time::timeout(
        AWAIT,
        Client::connect_token_ws(
            TokenWsOptions::new(
                TokenEndpoint::plain_loopback(relay_addr).expect("loopback endpoint"),
                ApiToken::new(ws_token).expect("well-formed token"),
            )
            .with_body_codec(shamir_client::BodyCodec::Numeric),
        ),
    )
    .await
    .expect("public connect timeout")
    .expect("public connect");
    guard.mark("client connected through the relay");

    // A snapshot Event exists only when the table has rows at subscribe
    // time (an empty snapshot emits Ready alone), so the writer seeds one
    // row BEFORE the subscribe. The writer dials the fixture directly: the
    // relay still captures only the subscriber's first frame.
    let writer = tokio::time::timeout(
        AWAIT,
        Client::connect_token_ws(
            TokenWsOptions::new(
                fixture.plain_endpoint(),
                ApiToken::new(writer_token).expect("well-formed token"),
            )
            .with_body_codec(shamir_client::BodyCodec::Numeric),
        ),
    )
    .await
    .expect("writer connect timeout")
    .expect("writer connect");
    tokio::time::timeout(
        AWAIT,
        writer.execute("default", insert_batch("snap", &fixture.items_dict)),
    )
    .await
    .expect("seed timeout")
    .expect("seed row");
    guard.mark("seed row written before subscribe");

    // The subscribe IS the client's first request: its captured body is
    // pinned against the shared numeric encoder for the same builder batch.
    let sub_request = subscribe_batch("sub");
    let expected_request = execute_request(sub_request.clone());
    let resp = tokio::time::timeout(AWAIT, client.execute("default", sub_request))
        .await
        .expect("subscribe timeout")
        .expect("subscribe batch");
    let captured = tokio::time::timeout(AWAIT, rx)
        .await
        .expect("capture wait timeout")
        .expect("captured first frame");
    let envelope = RequestEnvelope::from_msgpack(&captured).expect("request envelope");
    assert_eq!(
        envelope.req,
        wire_encode(&expected_request).expect("numeric encode of the same builder batch"),
        "the public client's subscribe body on the wire is the shared numeric encoding"
    );
    guard.mark("subscribe request body pinned");

    // (ii) The numeric grant is projected into the typed value slot.
    let sub = grant_sub_from_value(&resp, "sub");

    // (iii) Snapshot Event BEFORE Ready, then a mutation Event (the seed
    // row written before the subscribe is the snapshot).
    let mut handle = client.subscribe_push(sub);
    let snapshot = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("snapshot push timeout")
        .expect("snapshot push");
    assert_eq!(snapshot.push, PushKind::Event);
    assert_eq!(snapshot.sub, sub);
    assert_eq!(snapshot.seq, 0);
    let ready = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("ready push timeout")
        .expect("ready push");
    assert_eq!(ready.push, PushKind::Ready);
    assert_eq!(ready.sub, sub);
    assert_eq!(ready.seq, 1);
    guard.mark("snapshot then ready observed in order");

    tokio::time::timeout(
        AWAIT,
        writer.execute("default", insert_batch("live", &fixture.items_dict)),
    )
    .await
    .expect("mutation timeout")
    .expect("mutation ack");
    let event = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("live push timeout")
        .expect("live push");
    assert_eq!(event.push, PushKind::Event);
    assert_eq!(event.sub, sub);
    assert_eq!(event.seq, 2);
    guard.mark("live event observed");

    // (iv) The numeric session survives a Ping.
    tokio::time::timeout(AWAIT, client.ping())
        .await
        .expect("ping timeout")
        .expect("ping after subscribe");

    // (v) Unsubscribe: the reply echoes the captured id. The server's
    // registry removal ABORTS the bridge task (ActiveSubscription::drop),
    // so NO `closed` push is emitted — the echo plus a healthy session
    // after a post-unsub mutation are the deactivation evidence.
    let resp = tokio::time::timeout(
        AWAIT,
        client.execute("default", unsubscribe_batch("uns", sub)),
    )
    .await
    .expect("unsubscribe timeout")
    .expect("unsubscribe batch");
    let result = resp.results.get(&OpSlot(0)).expect("unsubscribe result");
    let Some(QueryResultValue::Grant(SubscriptionResultValue::Unsubscribe(grant))) = &result.value
    else {
        panic!(
            "unsubscribe alias carries a typed grant, got {:?}",
            result.value
        )
    };
    assert!(grant.unsubscribe_grant, "unsubscribe grant marker is true");
    assert_eq!(
        grant.sub_id, sub,
        "unsubscribe grant echoes the captured id"
    );
    tokio::time::timeout(
        AWAIT,
        writer.execute("default", insert_batch("post-unsub", &fixture.items_dict)),
    )
    .await
    .expect("post-unsub mutation timeout")
    .expect("post-unsub mutation ack");
    tokio::time::timeout(AWAIT, client.ping())
        .await
        .expect("ping timeout")
        .expect("ping after unsubscribe");
    guard.mark("unsubscribe echo and post-unsub silence accepted");

    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("client close timeout");
    tokio::time::timeout(AWAIT, writer.close())
        .await
        .expect("writer close timeout");
    drop(relay);
    shutdown(fixture, &guard).await;
}

/// The typed `DbRequest::Execute` for one batch — kept as a tiny helper
/// so the pinned-body comparison reads declaratively.
fn execute_request(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch,
    }
}

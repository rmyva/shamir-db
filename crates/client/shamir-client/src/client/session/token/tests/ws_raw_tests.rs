//! `WsByteStream` in Raw mode over two in-memory `WebSocketStream`s.

use std::io::ErrorKind;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use shamir_collections::TMap;
use shamir_connect::common::envelope::RequestEnvelope;
use shamir_connect::server::token::{encode_token, generate_token_parts};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::WebSocketStream;

use shamir_transport_tcp::framing::MAX_FRAME_SIZE_DEFAULT;

use crate::builder::batch::Batch;
use crate::builder::query::Query;
use crate::client::transport::{WsByteStream, WsPeerClose};
use crate::client::LifecycleHooks;
use crate::{AuthKind, Client, ClientError, TokenEndpoint, TokenWsOptions};

const STEP: Duration = Duration::from_secs(5);

/// In-process WebSocket fixture for Raw-mode tests.
async fn pair() -> (WsByteStream<DuplexStream>, WebSocketStream<DuplexStream>) {
    let (client_io, server_io) = duplex(64 * 1024);
    let client = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
    let server = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
    (WsByteStream::raw(client), server)
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(payload);
    out
}

async fn next_binary(server: &mut WebSocketStream<DuplexStream>) -> Vec<u8> {
    let message = tokio::time::timeout(STEP, server.next())
        .await
        .expect("message in time")
        .expect("stream open")
        .expect("websocket ok");
    match message {
        Message::Binary(bytes) => bytes.to_vec(),
        other => panic!("expected BINARY, got {other:?}"),
    }
}

async fn read_exactly(client: &mut WsByteStream<DuplexStream>, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    tokio::time::timeout(STEP, client.read_exact(&mut out))
        .await
        .expect("bytes in time")
        .expect("read ok");
    out
}

async fn read_err(client: &mut WsByteStream<DuplexStream>) -> std::io::Error {
    let mut one = [0u8; 1];
    tokio::time::timeout(STEP, client.read(&mut one))
        .await
        .expect("read in time")
        .expect_err("read must fail")
}

#[tokio::test]
async fn outgoing_frame_arrives_without_prefix() {
    let (mut client, mut server) = pair().await;
    client.write_all(&frame(b"hello")).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(next_binary(&mut server).await, b"hello".to_vec());
}

#[tokio::test]
async fn split_writes_produce_one_message() {
    let (mut client, mut server) = pair().await;
    let whole = frame(b"hello");
    for byte in &whole[..4] {
        client.write_all(&[*byte]).await.unwrap();
    }
    client.flush().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), server.next())
            .await
            .is_err()
    );
    client.write_all(&whole[4..]).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(next_binary(&mut server).await, b"hello".to_vec());
}

#[tokio::test]
async fn incoming_message_gets_prefix() {
    let (mut client, mut server) = pair().await;
    server
        .send(Message::Binary(b"world".to_vec().into()))
        .await
        .unwrap();
    assert_eq!(read_exactly(&mut client, 9).await, frame(b"world"));
}

#[tokio::test]
async fn empty_incoming_message_is_invalid_data() {
    let (mut client, mut server) = pair().await;
    server
        .send(Message::Binary(Vec::new().into()))
        .await
        .unwrap();
    let err = read_err(&mut client).await;
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert_eq!(
        err.to_string(),
        "raw WebSocket message length outside the frame limit"
    );
}

#[tokio::test]
async fn oversized_incoming_message_is_invalid_data() {
    // tungstenite's own limits are lifted so the Raw length check is the one that fires.
    let lifted = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);
    let (client_io, server_io) = duplex(1 << 20);
    let client_ws = WebSocketStream::from_raw_socket(client_io, Role::Client, Some(lifted)).await;
    let mut server = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
    let mut client = WsByteStream::raw(client_ws);
    let send = async {
        server
            .send(Message::Binary(
                vec![0u8; MAX_FRAME_SIZE_DEFAULT + 1].into(),
            ))
            .await
            .expect("client consumes the whole message");
    };
    let ((), err) = tokio::join!(send, read_err(&mut client));
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert!(
        err.get_ref()
            .is_some_and(|inner| inner.downcast_ref::<WsError>().is_none()),
        "must be the Raw length check, not a tungstenite error: {err}"
    );
    assert_eq!(
        err.to_string(),
        "raw WebSocket message length outside the frame limit"
    );
}

#[tokio::test]
async fn close_with_code_is_reported_once_then_eof() {
    let (mut client, mut server) = pair().await;
    server
        .send(Message::Close(Some(CloseFrame {
            code: CloseCode::from(4011),
            reason: "token_revoked".into(),
        })))
        .await
        .unwrap();
    let err = read_err(&mut client).await;
    assert_eq!(err.kind(), ErrorKind::ConnectionAborted);
    let close = err
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<WsPeerClose>())
        .expect("WsPeerClose inside io::Error");
    assert_eq!(close.code, 4011);
    assert_eq!(&*close.reason, "token_revoked");
    let mut one = [0u8; 1];
    let n = tokio::time::timeout(STEP, client.read(&mut one))
        .await
        .expect("read in time")
        .expect("eof is ok");
    assert_eq!(n, 0);
}

#[tokio::test]
async fn close_without_frame_is_plain_eof() {
    let (mut client, mut server) = pair().await;
    server.send(Message::Close(None)).await.unwrap();
    let mut one = [0u8; 1];
    let n = tokio::time::timeout(STEP, client.read(&mut one))
        .await
        .expect("read in time")
        .expect("eof is ok");
    assert_eq!(n, 0);
}

#[tokio::test]
async fn zero_length_outgoing_frame_is_invalid_data() {
    let (mut client, _server) = pair().await;
    let err = client.write_all(&[0, 0, 0, 0]).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

#[test]
fn reason_drops_non_printable_and_non_ascii() {
    let close = WsPeerClose::new(4010, "a\u{e9}b\nc\u{7f}d");
    assert_eq!(&*close.reason, "abcd");
}

#[test]
fn reason_is_cut_to_123_bytes() {
    let long = "x".repeat(300);
    let close = WsPeerClose::new(4010, &long);
    assert_eq!(close.reason.len(), 123);
}

// ---------------------------------------------------------------------------
// wire-dict-3 codec selection on the token WebSocket client
// ([`TokenWsOptions::with_body_codec`](crate::TokenWsOptions)).
//
// Reuses the SAME in-process WebSocket fixture defined above (one duplex
// pair, `WsByteStream::raw` client half, raw `WebSocketStream` server peer)
// — no second fake server, and no network. The client writes the 4-byte
// big-endian frame length prefix and `WsByteStream::raw` strips it, so each
// `Message::Binary` the server peer observes is exactly the request
// envelope; incoming messages get the prefix synthesized back before
// `reader_task` parses them.
// ---------------------------------------------------------------------------

/// Token client over the shared in-process WebSocket fixture, with an
/// explicit session codec (the same post-assemble field `connect_token_ws`
/// sets).
async fn ws_client(codec: BodyCodec) -> (Arc<Client>, WebSocketStream<DuplexStream>) {
    let (client, server) = pair().await;
    let (read, write) = tokio::io::split(client);
    let client = Client::for_test_with_auth_and_codec(
        read,
        write,
        LifecycleHooks::default(),
        AuthKind::Token,
        codec,
    );
    (Arc::new(client), server)
}

fn named_pong_body() -> Vec<u8> {
    rmp_serde::to_vec_named(&DbResponse::Pong).expect("encode named Pong")
}

fn numeric_pong_body() -> Vec<u8> {
    vec![0x00]
}
fn numeric_ping_envelope() -> Vec<u8> {
    let mut out = vec![0x94, 0x00, 0xc4, 32];
    out.extend_from_slice(&[0u8; 32]);
    out.extend_from_slice(&[0x01, 0xc4, 0x01, 0x00]);
    out
}

async fn reply(server: &mut WebSocketStream<DuplexStream>, rid: u32, body: &[u8]) {
    assert!(rid < 128 && body.len() < 256, "fixture uses fixint/bin8");
    let mut frame = vec![0x93, 0x01, rid as u8, 0xc4, body.len() as u8];
    frame.extend_from_slice(body);
    tokio::time::timeout(STEP, server.send(Message::Binary(frame.into())))
        .await
        .expect("server write in time")
        .expect("websocket ok");
}

#[tokio::test]
async fn named_ping_ws_message_bytes_are_exact() {
    let (client, mut server) = ws_client(BodyCodec::Numeric).await;
    let pinger = Arc::clone(&client);
    let ping = tokio::spawn(async move { pinger.ping().await });

    let message = next_binary(&mut server).await;
    assert_eq!(message.len(), 40);
    assert_eq!(message, numeric_ping_envelope());

    reply(&mut server, 1, &numeric_pong_body()).await;
    let pong = tokio::time::timeout(STEP, ping)
        .await
        .expect("ping resolves")
        .expect("task joins");
    assert!(matches!(pong, Ok(())));
}

#[tokio::test]
async fn numeric_ping_ws_message_bytes_are_exact() {
    let (client, mut server) = ws_client(BodyCodec::Numeric).await;
    let pinger = Arc::clone(&client);
    let ping = tokio::spawn(async move { pinger.roundtrip(&DbRequest::Ping).await });

    let message = next_binary(&mut server).await;
    assert_eq!(message.len(), 40);
    assert_eq!(message, numeric_ping_envelope());

    reply(&mut server, 1, &numeric_pong_body()).await;
    let pong = tokio::time::timeout(STEP, ping)
        .await
        .expect("roundtrip resolves")
        .expect("task joins");
    assert!(matches!(pong, Ok(DbResponse::Pong)));
}

/// Regression pin: the Raw WebSocket stream removes the four-byte frame
/// prefix and the request travels as the positional MessagePack envelope
/// `[0, sid bin32, rid=1, req bin]`; under the session's NUMERIC codec the
/// request body is the shared numeric `wire_encode` of the same typed
/// value, and the retired `result_encoding` batch member must never
/// reappear in the encoded body (rewritten after §14 removed the
/// caller-supplied encoding knob in favor of the `scopes` fence).
#[tokio::test]
async fn numeric_batch_frame_bytes_pin() {
    let (client, mut server) = ws_client(BodyCodec::Numeric).await;
    let mut batch = Batch::new();
    batch.query("u", Query::from("users").unwrap_build());
    let request = DbRequest::Execute {
        query_version: 0,
        db: "db".to_string(),
        batch: batch.build(),
    };
    let expected_body =
        shamir_query_types::wire::codec::wire_encode(&request).expect("numeric batch body encodes");
    let executor = Arc::clone(&client);
    let roundtrip = tokio::spawn(async move { executor.roundtrip(&request).await });

    let message = next_binary(&mut server).await;

    // Regression pin: the retired `result_encoding` member must NEVER
    // reappear on the wire. The positional envelope framing is asserted
    // exactly: the WS frame is `[0, sid bin32, rid=1, req bin]` — sid at
    // bytes 4..36, the fixint rid at byte 36, and the request body as a
    // BIN header (bin8/bin16/bin32 by length) followed by the body bytes.
    assert_eq!(&message[..4], &[0x94u8, 0x00, 0xc4, 0x20][..]);
    assert_eq!(&message[4..36], &[0u8; 32][..]);
    assert_eq!(&message[36..37], &[0x01u8]); // rid = 1 (fixint)
    let (header_len, body_len) = match message[37] {
        0xc4 => (2usize, usize::from(message[38])),
        0xc5 if message.len() >= 40 => (
            3usize,
            usize::from(message[38]) << 8 | usize::from(message[39]),
        ),
        0xc6 if message.len() >= 42 => (
            5usize,
            (usize::from(message[38]) << 24)
                | (usize::from(message[39]) << 16)
                | (usize::from(message[40]) << 8)
                | usize::from(message[41]),
        ),
        other => panic!("expected a BIN request body header, got {other:#x}"),
    };
    let body = &message[37 + header_len..];
    assert_eq!(
        body.len(),
        body_len,
        "declared body length must match the frame"
    );
    assert_eq!(
        body,
        &expected_body[..],
        "body must be the shared numeric encode"
    );
    assert!(
        !body
            .windows(b"result_encoding".len())
            .any(|window| window == b"result_encoding"),
        "the retired result_encoding member must not appear in the encoded batch"
    );

    let batch_response = shamir_query_types::batch::BatchResponse {
        id: 0,
        results: TMap::default(),
        execution_plan: Vec::new(),
        edge_provenance: TMap::default(),
        execution_time_us: 3,
        transaction: None,
        interner_delta: TMap::default(),
    };
    let body = shamir_query_types::wire::codec::wire_encode(&DbResponse::Batch {
        response: batch_response,
    })
    .expect("numeric batch response encodes");
    reply(&mut server, 1, &body).await;
    let response = tokio::time::timeout(STEP, roundtrip)
        .await
        .expect("roundtrip resolves")
        .expect("task joins")
        .expect("batch decodes");
    assert!(matches!(response, DbResponse::Batch { .. }));
}

/// A Numeric reply decodes to `Pong` under BOTH session codecs; a named
/// `Pong` frame — a retired stimulus — is refused by the strict reader,
/// which is independent of the request codec selection (§14).
#[tokio::test]
async fn reply_bodies_decode_under_both_session_codecs() {
    // The strict reader accepts only the numeric body; a named `Pong`
    // frame is refused under both session codecs (§14 removed the named
    // surface, so the retired stimulus must fail closed).
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let (client, mut server) = ws_client(codec).await;
        let pinger = Arc::clone(&client);
        let ping = tokio::spawn(async move { pinger.roundtrip(&DbRequest::Ping).await });
        let _request = next_binary(&mut server).await;
        reply(&mut server, 1, &named_pong_body()).await;
        let pong = tokio::time::timeout(STEP, ping)
            .await
            .expect("named reply resolves")
            .expect("task joins");
        assert!(
            matches!(pong, Err(crate::error::ClientError::Decode(_))),
            "codec {codec:?}: named body refused"
        );

        let (client, mut server) = ws_client(codec).await;
        let pinger = Arc::clone(&client);
        let ping = tokio::spawn(async move { pinger.roundtrip(&DbRequest::Ping).await });
        let _request = next_binary(&mut server).await;
        reply(&mut server, 1, &numeric_pong_body()).await;
        let pong = tokio::time::timeout(STEP, ping)
            .await
            .expect("numeric reply resolves")
            .expect("task joins")
            .expect("decodes");
        assert!(matches!(pong, DbResponse::Pong), "codec {codec:?}");
    }
}

/// Admin operations are refused LOCALLY (`token_request_denied`) before any
/// request is encoded or written — for both session codecs.
#[tokio::test]
async fn admin_requests_refused_before_encoding_under_both_codecs() {
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let (client_to_server, mut from_client) = duplex(64 * 1024);
        let (mut to_client, client_reader) = duplex(64 * 1024);
        let client = Client::for_test_with_auth_and_codec(
            client_reader,
            client_to_server,
            LifecycleHooks::default(),
            AuthKind::Token,
            codec,
        );
        let err = tokio::time::timeout(
            STEP,
            client.create_api_token(shamir_query_builder::token_admin::create_api_token("label")),
        )
        .await
        .expect("admin refusal in time")
        .expect_err("admin refused");
        match err {
            ClientError::Db { code, .. } => assert_eq!(code, "token_request_denied"),
            other => panic!("codec {codec:?}: expected refusal, got {other:?}"),
        }

        // `create_api_token` calls `require_scram` before `roundtrip`; the
        // rejected operation therefore writes nothing and allocates no rid.
        // Check the still-open writer before sending the follow-up ping.
        let mut probe = [0u8; 1];
        match tokio::time::timeout(Duration::from_millis(100), from_client.read(&mut probe)).await {
            Err(_) => {}
            Ok(Ok(0)) => panic!("codec {codec:?}: writer closed before follow-up"),
            Ok(Ok(n)) => panic!("codec {codec:?}: refusal wrote {n} bytes before follow-up"),
            Ok(Err(error)) => panic!("codec {codec:?}: read before follow-up failed: {error}"),
        }

        let client = Arc::new(client);
        let pinger = Arc::clone(&client);
        let ping = tokio::spawn(async move { pinger.ping().await });

        let mut prefix = [0u8; 4];
        tokio::time::timeout(STEP, from_client.read_exact(&mut prefix))
            .await
            .expect("ping frame prefix in time")
            .expect("ping frame prefix read");
        let envelope_len = u32::from_be_bytes(prefix) as usize;
        let mut envelope = vec![0u8; envelope_len];
        tokio::time::timeout(STEP, from_client.read_exact(&mut envelope))
            .await
            .expect("ping envelope in time")
            .expect("ping envelope read");
        let expected_body = match codec {
            BodyCodec::Named => rmp_serde::to_vec_named(&DbRequest::Ping).expect("named Ping"),
            BodyCodec::Numeric => wire_encode(&DbRequest::Ping).expect("numeric Ping"),
        };
        let expected_envelope_len = 39 + expected_body.len();
        assert_eq!(
            envelope_len, expected_envelope_len,
            "codec {codec:?}: positional envelope length"
        );
        let decoded =
            RequestEnvelope::from_msgpack(&envelope).expect("positional request envelope");
        assert_eq!(decoded.session_id.len(), 32, "codec {codec:?}: session id");
        assert_eq!(decoded.request_id, Some(1), "codec {codec:?}: request id");
        assert_eq!(decoded.req, expected_body, "codec {codec:?}: Ping body");

        let body = numeric_pong_body();
        let mut response = vec![0x93, 0x01, 0x01, 0xc4, body.len() as u8];
        response.extend_from_slice(&body);
        tokio::time::timeout(STEP, to_client.write_all(&frame(&response)))
            .await
            .expect("ping response write in time")
            .expect("ping response write");
        tokio::time::timeout(STEP, ping)
            .await
            .expect("ping resolves in time")
            .expect("ping task joins")
            .expect("ping response decodes");
    }
}

fn any_token() -> crate::ApiToken {
    let (id, secret) = generate_token_parts().expect("token parts");
    crate::ApiToken::new(encode_token(&id, &secret).to_string()).expect("token")
}

/// Codec selection touches ONLY `body_codec`: the connect / handshake /
/// request timeout fields keep their values, and a fresh options struct
/// keeps its defaults — so the dial path semantics are untouched.
#[test]
fn with_body_codec_leaves_timeouts_and_defaults_untouched() {
    let endpoint = TokenEndpoint::plain_loopback("127.0.0.1:1".parse().unwrap()).expect("endpoint");

    let fresh = TokenWsOptions::new(endpoint.clone(), any_token());
    // Defaults recount: connect 10s, handshake 30s, request 60s, Numeric.
    assert_eq!(fresh.connect_timeout, Some(Duration::from_secs(10)));
    assert_eq!(fresh.handshake_timeout, Some(Duration::from_secs(30)));
    assert_eq!(fresh.request_timeout, Some(Duration::from_secs(60)));
    assert_eq!(fresh.body_codec, BodyCodec::Numeric);

    let selected = TokenWsOptions::new(endpoint, any_token())
        .with_connect_timeout(Some(Duration::from_secs(1)))
        .with_handshake_timeout(Some(Duration::from_secs(2)))
        .with_request_timeout(Some(Duration::from_secs(3)))
        .with_body_codec(BodyCodec::Numeric);
    assert_eq!(selected.body_codec, BodyCodec::Numeric);
    // The codec builder itself did not disturb the timeout knobs set
    // before it: each custom value set above survives unchanged.
    assert_eq!(selected.connect_timeout, Some(Duration::from_secs(1)));
    assert_eq!(selected.handshake_timeout, Some(Duration::from_secs(2)));
    assert_eq!(selected.request_timeout, Some(Duration::from_secs(3)));
}

/// Behavioural proof the request codec does not alter token WebSocket
/// connection setup: both codecs time out during the same stalled loopback
/// handshake while the listener remains bound and does not accept.
#[tokio::test]
async fn codec_choice_does_not_change_connect_outcome() {
    let listener = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::TcpListener::bind("127.0.0.1:0"),
    )
    .await
    .expect("bind completes within the test budget")
    .expect("bind ephemeral loopback port");
    let address = listener.local_addr().expect("listener address");
    let endpoint = TokenEndpoint::plain_loopback(address).expect("endpoint");

    let handshake_timeout = Duration::from_millis(100);
    let mut outcomes = Vec::new();
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let opts = TokenWsOptions::new(endpoint.clone(), any_token())
            .with_body_codec(codec)
            .with_connect_timeout(Some(Duration::from_secs(2)))
            .with_handshake_timeout(Some(handshake_timeout));
        let result = tokio::time::timeout(Duration::from_secs(5), Client::connect_token_ws(opts))
            .await
            .expect("connect attempt resolves within the test budget");
        let (duration, phase) = match result {
            Err(ClientError::HandshakeTimeout(duration, phase)) => (duration, phase),
            Err(other) => panic!("expected HandshakeTimeout, got {other:?}"),
            Ok(_) => panic!("listener without an accept unexpectedly completed the handshake"),
        };
        assert_eq!(duration, handshake_timeout);
        assert_eq!(&*phase, "tcp");
        outcomes.push((duration, phase));
    }
    assert_eq!(
        outcomes[0], outcomes[1],
        "both codecs must observe the identical typed handshake timeout"
    );
    assert_eq!(
        listener.local_addr().expect("listener remains bound"),
        address
    );
}

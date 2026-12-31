//! A reply without room in one frame is refused, and its connection goes on
//! with the other requests: over a narrow writer, and over the two real ones
//! at their real bound.
//!
//! Mounted by `flow/tests/mod.rs`, whose login fixture it uses.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::frames::session::SessionFrame;
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::Session;
use shamir_query_types::wire::preflight::{decode_db_response, encode_reply};
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_transport_tcp::framing::{read_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_ws::framing::{ws_recv, MAX_WS_FRAME_SIZE};
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, Semaphore};
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::WebSocketStream;

use super::support::{
    duplex, request_frame, scram_login, FixtureCores, PeerFramer, FIXTURE_PASSWORD,
};
use crate::connection::reply_room;
use crate::connection::support::reply_room::refusal_without_room;
use crate::framer::{FrameWriter, Framer, FramerError, TcpFramer, WsFramer};

/// Only for a hang: the real frames are 16 MiB.
const WATCHDOG: Duration = Duration::from_secs(60);

/// The shared refusal helper accepts a body at the exact boundary and emits
/// `ResultTooLarge` when the same body is one byte over the available room.
#[test]
fn shared_refusal_uses_the_inclusive_body_boundary() {
    let body = encode_reply(&DbResponse::Repl(ReplResponse::Hello {
        leader_epoch: 1,
        repos: Vec::new(),
    }))
    .expect("Hello body encodes");

    assert!(refusal_without_room(body.len(), body.len()).is_none());

    let refusal = refusal_without_room(body.len(), body.len() - 1)
        .expect("one byte too little refuses the body");
    assert!(matches!(
        decode_db_response(&refusal).expect("refusal decodes"),
        DbResponse::Error { fault } if fault.code == WireFaultCode::ResultTooLarge
    ));
}

/// Bound of the narrow writer; a body of this order still has the longest head.
const NARROW: usize = 100 * 1024;

const WAIT: u8 = 0;
const OVER_THE_ROOM: u8 = 1;
const THE_WHOLE_ROOM: u8 = 2;

/// Answers with as many bytes as the request asks for.
struct AsLongAsAsked {
    /// Lets the waiting request answer.
    release: Semaphore,
}

impl RequestHandler for AsLongAsAsked {
    fn handle<'a>(
        &'a self,
        _session: &'a Session,
        req: &'a [u8],
        _conn: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        Box::pin(async move {
            let room = reply_room().ok_or("the request does not know its room")?;
            match req {
                [WAIT] => {
                    let _turn = self.release.acquire().await.map_err(|e| e.to_string())?;
                    Ok(b"done".to_vec())
                }
                [OVER_THE_ROOM] => Ok(vec![0; room + 1]),
                [THE_WHOLE_ROOM] => Ok(vec![0; room]),
                other => Err(format!("unknown request {other:?}")),
            }
        })
    }
}

/// Login and requests over the channels of the fixture, replies through `W`.
struct RepliesThrough<W>(PeerFramer, W);

impl<W: FrameWriter + 'static> Framer for RepliesThrough<W> {
    type Reader = <PeerFramer as Framer>::Reader;
    type Writer = W;

    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        self.0.read_frame_into(max, buf).await
    }

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        self.0.write_frame_into(payload, scratch).await
    }

    async fn shutdown(&mut self) {
        self.0.shutdown().await;
    }

    fn split(self) -> (Self::Reader, Self::Writer) {
        (self.0.split().0, self.1)
    }
}

/// Refuses a frame over [`NARROW`], as the real writers do over their bound.
struct NarrowWriter(mpsc::Sender<Vec<u8>>);

impl FrameWriter for NarrowWriter {
    fn max_frame(&self) -> usize {
        NARROW
    }

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        _scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        if payload.len() > NARROW {
            return Err(FramerError::TooLarge {
                actual: payload.len(),
                max: NARROW,
            });
        }
        self.0
            .send(payload.to_vec())
            .await
            .map_err(|_| FramerError::Io("the client is gone".to_owned()))
    }

    async fn shutdown(&mut self) {}
}

/// The client's end of the reply direction.
trait Client {
    async fn frame(&mut self) -> Vec<u8>;
}

impl Client for mpsc::Receiver<Vec<u8>> {
    async fn frame(&mut self) -> Vec<u8> {
        self.recv().await.expect("the connection is open")
    }
}

impl Client for DuplexStream {
    async fn frame(&mut self) -> Vec<u8> {
        read_frame(self, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("the connection is open")
    }
}

impl Client for WebSocketStream<DuplexStream> {
    async fn frame(&mut self) -> Vec<u8> {
        ws_recv(self, MAX_WS_FRAME_SIZE)
            .await
            .expect("the connection is open")
    }
}

/// The next reply: its request id, its body and the length of its frame.
async fn reply(client: &mut impl Client) -> (Option<u32>, Vec<u8>, usize) {
    let frame = tokio::time::timeout(WATCHDOG, client.frame())
        .await
        .expect("a reply within the watchdog");
    match SessionFrame::decode(&frame).expect("a session frame") {
        SessionFrame::Response(response) => (response.request_id, response.res, frame.len()),
        other => panic!("expected a response, got {other:?}"),
    }
}

/// While one request runs, another gets a reply that is one byte too long and a
/// third one that fills the frame of `max_frame` bytes.
async fn only_the_long_reply_is_refused(
    writer: impl FrameWriter + 'static,
    client: &mut impl Client,
    max_frame: usize,
) {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let handler = Arc::new(AsLongAsAsked {
        release: Semaphore::new(0),
    });
    let ctx = cores.connection(Arc::clone(&handler) as Arc<dyn RequestHandler>);
    let (framer, mut peer) = duplex();
    let connection = FixtureCores::spawn(ctx, RepliesThrough(framer, writer));
    let login = scram_login(&mut peer, FIXTURE_PASSWORD.as_bytes()).await;
    // Ids of the greatest length: the frame has its longest envelope.
    let id = |sequence: u32| u32::MAX - sequence;
    let ask = |sequence: u32, what: u8| {
        let (grant, holder) = (&login.grant, &login.holder);
        request_frame(grant, holder, u64::from(sequence), id(sequence), &[what])
    };

    peer.send_frame(ask(0, WAIT)).await;
    peer.send_frame(ask(1, OVER_THE_ROOM)).await;
    let (request, body, _) = reply(client).await;
    assert_eq!(request, Some(id(1)));
    match decode_db_response(&body).expect("a database reply") {
        DbResponse::Error { fault } => assert_eq!(fault.code, WireFaultCode::ResultTooLarge),
        other => panic!("expected a refusal, got {other:?}"),
    }

    peer.send_frame(ask(2, THE_WHOLE_ROOM)).await;
    let (request, _, frame) = reply(client).await;
    assert_eq!(request, Some(id(2)));
    assert_eq!(
        frame, max_frame,
        "the room leaves nothing of a frame unused"
    );

    handler.release.add_permits(1);
    let (request, body, _) = reply(client).await;
    assert_eq!((request, body), (Some(id(0)), b"done".to_vec()));

    peer.close_inbound();
    tokio::time::timeout(WATCHDOG, connection)
        .await
        .expect("the connection ends within the watchdog")
        .expect("the connection task does not panic");
}

#[tokio::test]
async fn a_long_reply_is_refused_beside_a_running_request() {
    let (replies, mut client) = mpsc::channel(4);
    only_the_long_reply_is_refused(NarrowWriter(replies), &mut client, NARROW).await;
}

/// TLS and plain TCP, local sockets, QUIC and WebTransport use this writer.
#[tokio::test]
async fn a_long_reply_is_refused_on_a_byte_stream() {
    let (server, mut client) = tokio::io::duplex(256 * 1024);
    let (_reader, writer) = TcpFramer::new(server).split();
    only_the_long_reply_is_refused(writer, &mut client, MAX_FRAME_SIZE_DEFAULT).await;
}

#[tokio::test]
async fn a_long_reply_is_refused_on_a_websocket() {
    let (server, client) = tokio::io::duplex(256 * 1024);
    let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
    // As the clients set it: a message has the inner length prefix too.
    let wire = Some(MAX_WS_FRAME_SIZE + 4);
    let config = WebSocketConfig::default()
        .max_message_size(wire)
        .max_frame_size(wire);
    let mut client = WebSocketStream::from_raw_socket(client, Role::Client, Some(config)).await;
    let (_reader, writer) = WsFramer::new(server).split();
    only_the_long_reply_is_refused(writer, &mut client, MAX_WS_FRAME_SIZE).await;
}

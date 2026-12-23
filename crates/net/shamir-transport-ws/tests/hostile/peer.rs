//! In-memory peers and real-producer seed capture for the hostile-input suite.
//!
//! All seeds come from the crate's own encoders (`ws_send_sink`,
//! `ws_send_sink_raw`) or tungstenite's public frame encoder
//! (`FrameHeader` + `Frame::format`); no hand-typed wire bytes.

use futures_util::StreamExt;
use shamir_transport_ws::framing::{ws_send_sink, ws_send_sink_raw};
use std::io::Cursor;
use std::io::Result as IoResult;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::io::{duplex, AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Control, Data, OpCode};
use tokio_tungstenite::tungstenite::protocol::frame::{Frame, FrameHeader};
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::WebSocketStream;

use super::rng::Xorshift;

/// Duplex buffer capacity per in-memory peer.
pub const PEER_BUF: usize = 64 * 1024;

/// Read/write tee that records every byte written through it.
pub struct Tee<S> {
    inner: S,
    log: Arc<Mutex<Vec<u8>>>,
}

impl<S> Tee<S> {
    #[must_use]
    pub fn new(inner: S) -> (Self, Arc<Mutex<Vec<u8>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let handle = Arc::clone(&log);
        (Self { inner, log }, handle)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Tee<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<IoResult<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tee<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<IoResult<usize>> {
        let polled = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &polled {
            if let Ok(mut log) = self.log.lock() {
                log.extend_from_slice(&buf[..*n]);
            }
        }
        polled
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<IoResult<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<IoResult<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Snapshot of a tee log.
#[must_use]
pub fn log_snapshot(log: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
    log.lock().expect("tee log poisoned").clone()
}

/// Server-side `WebSocketStream` plus a raw byte writer for the peer wire.
pub async fn server_and_raw() -> (WebSocketStream<DuplexStream>, DuplexStream) {
    let (a, b) = duplex(PEER_BUF);
    let server = WebSocketStream::from_raw_socket(a, Role::Server, None).await;
    (server, b)
}

/// Client-side `WebSocketStream` whose writes are teed. The opposite
/// duplex endpoint is returned so the peer stays live while frames are
/// sent.
pub async fn teed_client() -> (
    DuplexStream,
    WebSocketStream<Tee<DuplexStream>>,
    Arc<Mutex<Vec<u8>>>,
) {
    let (a, b) = duplex(PEER_BUF);
    let (tee, log) = Tee::new(b);
    let client = WebSocketStream::from_raw_socket(tee, Role::Client, None).await;
    (a, client, log)
}

/// Server websocket, teed client websocket and the tee log over one duplex.
pub async fn teed_pair() -> (
    WebSocketStream<DuplexStream>,
    WebSocketStream<Tee<DuplexStream>>,
    Arc<Mutex<Vec<u8>>>,
) {
    let (a, b) = duplex(PEER_BUF);
    let server = WebSocketStream::from_raw_socket(a, Role::Server, None).await;
    let (tee, log) = Tee::new(b);
    let client = WebSocketStream::from_raw_socket(tee, Role::Client, None).await;
    (server, client, log)
}

/// Real output of `ws_send_sink` for `payload`: one masked wire frame
/// carrying `[u32_be len][payload]`, captured through the tee while the
/// peer endpoint stays live for the duration of the send.
pub async fn captured_prefixed_frame(payload: &[u8]) -> Vec<u8> {
    let (_peer, client, log) = teed_client().await;
    let (mut sink, _stream) = client.split();
    ws_send_sink(&mut sink, payload)
        .await
        .expect("seed capture send");
    log_snapshot(&log)
}

/// Real output of `ws_send_sink_raw` for `payload`: one masked wire frame
/// carrying exactly `payload`, captured through the live tee.
pub async fn captured_raw_frame(payload: &[u8]) -> Vec<u8> {
    let (_peer, client, log) = teed_client().await;
    let (mut sink, _stream) = client.split();
    ws_send_sink_raw(&mut sink, payload)
        .await
        .expect("seed capture send");
    log_snapshot(&log)
}

/// Deterministic 4-byte mask from the suite PRNG (mask bytes are encoder
/// parameters, not seed content).
#[must_use]
pub fn prng_mask(rng: &mut Xorshift) -> [u8; 4] {
    let v = rng.next_u64();
    [v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8]
}

/// Encode a wire frame with tungstenite's public frame encoder.
///
/// `mask = Some(..)` produces a client-legal masked frame; `None` the
/// unmasked variant. Deterministic given `rng`.
#[must_use]
pub fn encode_wire_frame(rng: &mut Xorshift, mut header: FrameHeader, payload: &[u8]) -> Vec<u8> {
    header.mask = Some(prng_mask(rng));
    let frame = Frame::from_payload(header, payload.to_vec().into());
    let mut out = Vec::new();
    frame.format(&mut out).expect("frame format");
    out
}

/// Parse a real wire frame into header, header length and logical body
/// (no raw-byte scanning; both lengths come from the parsed header
/// itself). Client frames are masked on the wire, so the body is
/// unmasked here with a phase-0 XOR over the header-reported mask,
/// returning the logical payload the encoder was given.
#[must_use]
pub fn parse_wire_frame(wire: &[u8]) -> (FrameHeader, usize, Vec<u8>) {
    let mut cursor = Cursor::new(wire);
    let (header, payload_len) = FrameHeader::parse(&mut cursor)
        .expect("tungstenite header parse")
        .expect("frame header present");
    let header_len = header.len(payload_len);
    let payload_len = usize::try_from(payload_len).expect("payload length fits usize");
    let body_start = header_len;
    let body_end = body_start
        .checked_add(payload_len)
        .expect("body length fits usize");
    assert!(
        body_end <= wire.len(),
        "header reports {body_start}+{payload_len} bytes but wire holds {} bytes",
        wire.len()
    );
    let mut body = wire[body_start..body_end].to_vec();
    if let Some(mask) = header.mask {
        for (i, byte) in body.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
    }
    (header, header_len, body)
}

/// A legal client binary-data frame header (FIN, no fragmentation).
#[must_use]
pub fn binary_header() -> FrameHeader {
    FrameHeader {
        is_final: true,
        rsv1: false,
        rsv2: false,
        rsv3: false,
        opcode: OpCode::Data(Data::Binary),
        mask: None,
    }
}

/// One masked client control-frame wire frame (`control` opcode) with
/// `len` payload bytes; `is_final = false` yields a fragmented control.
#[must_use]
pub fn control_wire_frame(
    rng: &mut Xorshift,
    control: Control,
    len: usize,
    is_final: bool,
) -> Vec<u8> {
    let header = FrameHeader {
        is_final,
        opcode: OpCode::Control(control),
        ..binary_header()
    };
    encode_wire_frame(rng, header, &vec![0x42_u8; len])
}

/// One masked client PING wire frame with `len` payload bytes.
#[must_use]
pub fn ping_wire_frame(rng: &mut Xorshift, len: usize, is_final: bool) -> Vec<u8> {
    control_wire_frame(rng, Control::Ping, len, is_final)
}

/// Write raw wire bytes to the peer and half-close (EOF), so a truncated
/// frame terminates the server read instead of hanging.
pub async fn write_raw_then_eof(mut raw: DuplexStream, bytes: &[u8]) {
    raw.write_all(bytes).await.expect("raw write");
    raw.shutdown().await.expect("raw eof");
}

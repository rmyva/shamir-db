//! Transport-agnostic frame channel — abstracts the difference between
//! length-prefix-over-TLS-TCP and length-prefix-over-WebSocket-binary so
//! [`crate::connection::handle_connection`] can drive both with a single
//! code path.
//!
//! # Why a trait
//!
//! `handle_connection` does only three things to its underlying channel:
//! `read_frame_into`, `write_frame_into`, `shutdown`. Two transports
//! satisfy that contract today:
//!
//! 1. **TCP+TLS** — `tokio_rustls::server::TlsStream<TcpStream>` split into
//!    read/write halves, framing supplied by `shamir-transport-tcp`.
//! 2. **WSS** — `tokio_tungstenite::WebSocketStream<TlsStream<TcpStream>>`,
//!    framing supplied by `shamir-transport-ws` (one BINARY message per
//!    frame, with a redundant inner length prefix for defence-in-depth).
//!
//! Both are `Send` and used only via `&mut`, which lets us monomorphise
//! `handle_connection<F: Framer>` with zero virtual-dispatch overhead.
//!
//! # Splitting for future duplex loops
//!
//! Every `Framer` exposes a [`Framer::split`] method that decomposes the
//! whole framer into a ([`FrameReader`], [`FrameWriter`]) pair.  Callers
//! that need to drive the read and write directions from separate tasks
//! (future duplex request loops, M1) can call `split` after the auth
//! handshake and hand each half to its own task.
//!
//! The `handle_connection` / `run_handshake` path continues to work on the
//! whole framer; only the request loop uses the halves.
//!
//! # Non-blocking
//!
//! Every method is `async`; the underlying TCP and WS implementations are
//! tokio-driven futures. There is no blocking I/O on the runtime worker.
//! The framer itself runs no KDF: CPU-bound Argon2id work lives outside
//! this layer (server account creation goes through the boot gate in
//! `spawn_blocking`; SCRAM proof verification uses no Argon2), so
//! framing stays cheap and keeps the runtime responsive.

use crate::connection::{AdmittedRequest, RequestBudget};
use futures_util::{
    stream::{SplitSink, SplitStream},
    SinkExt, StreamExt,
};
use shamir_transport_tcp::framing::{
    read_frame_body, read_frame_into as tcp_read_frame_into, read_frame_len,
    write_frame_into as tcp_write_frame_into,
    write_frame_prereserved as tcp_write_frame_prereserved, MAX_FRAME_SIZE_DEFAULT,
};
use shamir_transport_ws::framing::{
    ws_send_sink, ws_send_sink_prereserved, WsFrameError, MAX_WS_FRAME_SIZE,
};
use shamir_transport_ws::PreAuthGate;
use std::future::Future;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use thiserror::Error;
use tokio::io::{split, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::time::{timeout_at, Instant};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

/// Unified error surface — collapses the per-transport error types into
/// the shape `connection.rs` cares about.
#[derive(Debug, Error)]
pub enum FramerError {
    /// Underlying I/O error (or transport-specific wire error).
    #[error("framer io: {0}")]
    Io(String),
    /// Peer closed the channel cleanly.
    #[error("peer closed")]
    PeerClose,
    /// Frame larger than the configured cap.
    #[error("frame too large: {actual} > {max}")]
    TooLarge { actual: usize, max: usize },
    /// Malformed frame at the framing layer (e.g. WS length-prefix
    /// mismatch, unexpected message type).
    #[error("framer decode: {0}")]
    Decode(String),
    /// No room for the request body in the shared budget in time.
    #[error("server busy")]
    Busy,
    /// The peer sent a data type unsupported by the framed protocol.
    #[error("unsupported data: {0}")]
    UnsupportedData(String),
}

impl FramerError {
    /// Return the protocol close code and reason for a rejectable WS error.
    pub fn ws_close_code(&self) -> Option<(u16, &'static str)> {
        match self {
            Self::TooLarge { .. } => Some((1009, "message too large")),
            Self::Decode(_) => Some((1002, "protocol error")),
            Self::UnsupportedData(_) => Some((1003, "unsupported data")),
            Self::Busy => Some((1013, "server_busy")),
            Self::Io(_) | Self::PeerClose => None,
        }
    }
}

/// Return the standard reason phrase used for a WebSocket close code.
/// (Rehomed from `shamir-server-security` `http_ws`, which is removed
/// with the token transports; the token-specific 4000–4014 codes are gone.)
pub fn close_reason(code: u16) -> &'static str {
    match code {
        1000 => "normal closure",
        1002 => "protocol error",
        1003 => "unsupported data",
        1009 => "message too large",
        1013 => "server_busy",
        4003 => "heartbeat_timeout",
        _ => "",
    }
}

/// Share a pending rejection close code between the reader and writer tasks.
#[derive(Clone, Default)]
pub struct CloseIntent(Arc<AtomicU16>);
impl CloseIntent {
    /// Create an empty close intent.
    pub fn new() -> Self {
        Self::default()
    }
    /// Record the WebSocket close code associated with a framing error.
    pub fn set(&self, error: &FramerError) {
        if let Some((code, _)) = error.ws_close_code() {
            self.0.store(code, Ordering::Relaxed);
        }
    }
    /// Record an explicit WebSocket close code.
    pub fn set_code(&self, code: u16) {
        self.0.store(code, Ordering::Relaxed);
    }
    /// Take and clear the pending WebSocket close code, if any.
    pub fn take(&self) -> Option<u16> {
        match self.0.swap(0, Ordering::Relaxed) {
            0 => None,
            code => Some(code),
        }
    }
}

// ---------------------------------------------------------------------------
// FrameReader / FrameWriter — directional half-traits
// ---------------------------------------------------------------------------

/// Read half of a split framer.  Owns the read direction only; can be moved
/// to a dedicated reader task for future duplex request loops.
pub trait FrameReader: Send {
    /// Read one frame into `buf`. Identical semantics to
    /// [`Framer::read_frame_into`].
    fn read_frame_into<'a>(
        &'a mut self,
        max: usize,
        buf: &'a mut Vec<u8>,
    ) -> impl Future<Output = Result<(), FramerError>> + Send + 'a;
    /// Record whether the reader is parked and not polling the socket.
    fn set_reader_parked(&mut self, _parked: bool) {}
    /// [`Self::read_frame_into`] under `budget`. The returned reservation
    /// holds the body's bytes (and its account share). This default charges
    /// once the transport has the whole message; a transport that sees the
    /// length first charges before reading.
    fn read_frame_admitted<'a>(
        &'a mut self,
        max: usize,
        buf: &'a mut Vec<u8>,
        budget: &'a RequestBudget,
    ) -> impl Future<Output = Result<Option<AdmittedRequest>, FramerError>> + Send + 'a {
        async move {
            self.read_frame_into(max, buf).await?;
            self.set_reader_parked(true);
            let admitted = budget.admit(buf.len()).await;
            self.set_reader_parked(false);
            admitted
        }
    }
    /// Drain the peer until EOF. The default re-enters framed reads, which
    /// suits message-discrete transports (WS) that keep no partial frame
    /// state across cancellation; the TCP impl drains raw bytes instead,
    /// because a cancelled read can leave mid-frame bytes that must not be
    /// re-parsed (four zero octets would parse as the close sentinel).
    fn drain_until_eof<'a>(&'a mut self, max: usize) -> impl Future<Output = ()> + Send + 'a {
        async move {
            let mut scratch = Vec::new();
            while self.read_frame_into(max, &mut scratch).await.is_ok() {}
        }
    }
}

/// Write half of a split framer.  Owns the write direction and the shutdown
/// operation; can be moved to a dedicated writer task for future duplex
/// request loops.
pub trait FrameWriter: Send {
    /// Longest payload of a frame this writer sends. A longer one is an error,
    /// and the connection ends with it: whoever builds a frame asks before.
    fn max_frame(&self) -> usize;

    /// Write one frame. Identical semantics to [`Framer::write_frame_into`].
    fn write_frame_into<'a>(
        &'a mut self,
        payload: &'a [u8],
        scratch: &'a mut Vec<u8>,
    ) -> impl Future<Output = Result<(), FramerError>> + Send + 'a;

    /// Write one frame from an already length-prefixed buffer (4-byte BE
    /// `u32` length + payload). Avoids the internal memcpy that
    /// `write_frame_into` does to prepend the length prefix. See
    /// [`Framer::write_frame_prereserved`] for the full contract.
    fn write_frame_prereserved<'a>(
        &'a mut self,
        buf: Vec<u8>,
    ) -> impl Future<Output = Result<(), FramerError>> + Send + 'a {
        async move {
            if buf.len() < 4 {
                return Err(FramerError::Decode(
                    "write_frame_prereserved: buffer shorter than 4-byte length prefix".into(),
                ));
            }
            let declared = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            if declared != buf.len() - 4 {
                return Err(FramerError::Decode(format!(
                    "write_frame_prereserved: length prefix {declared} != payload {}",
                    buf.len() - 4
                )));
            }
            self.write_frame_into(&buf[4..], &mut Vec::new()).await
        }
    }
    /// Send a Close frame with the provided status code and reason.
    fn close_with<'a>(
        &'a mut self,
        code: u16,
        reason: &'a str,
    ) -> impl Future<Output = ()> + Send + 'a {
        async move {
            let _ = (code, reason);
            self.shutdown().await
        }
    }
    /// Return the shared heartbeat state when this writer supports it.
    fn heartbeat_state(&self) -> Option<shamir_transport_ws::HeartbeatState> {
        None
    }
    /// Send a heartbeat Ping with its opaque payload.
    fn send_heartbeat<'a>(
        &'a mut self,
        _payload: [u8; 8],
    ) -> impl Future<Output = Result<(), FramerError>> + Send + 'a {
        async { Err(FramerError::Io("heartbeat unsupported".into())) }
    }
    /// Half-close the write side; best-effort, no error reporting.
    fn shutdown<'a>(&'a mut self) -> impl Future<Output = ()> + Send + 'a;
}

// ---------------------------------------------------------------------------
// Framer — bidirectional (whole-framer) trait
// ---------------------------------------------------------------------------

/// Bidirectional frame channel — what `handle_connection` actually needs.
///
/// `read_frame_into` consumes one frame from the wire and overwrites
/// `buf`'s contents (zero-allocation in steady state because the caller
/// reuses the same `Vec`).
///
/// `write_frame_into` sends one frame; for transports that don't need a
/// scratch buffer (WS), the parameter is ignored.
///
/// `shutdown` half-closes the write side. Read side will see EOF on the
/// peer's next attempt.
///
/// `split` decomposes the framer into a ([`FrameReader`], [`FrameWriter`])
/// pair for use in duplex task layouts.  See [module-level docs](self) for
/// context.
pub trait Framer: Send {
    /// The read half produced by [`split`](Framer::split).
    type Reader: FrameReader + 'static;
    /// The write half produced by [`split`](Framer::split).
    type Writer: FrameWriter + 'static;

    /// Read one frame into `buf`. Errors are best-effort classified into
    /// [`FramerError`] variants.
    fn read_frame_into<'a>(
        &'a mut self,
        max: usize,
        buf: &'a mut Vec<u8>,
    ) -> impl Future<Output = Result<(), FramerError>> + Send + 'a;

    /// Write one frame. `scratch` is reused for zero-allocation framing
    /// where applicable (TCP); ignored for transports that build their
    /// own buffer (WS).
    fn write_frame_into<'a>(
        &'a mut self,
        payload: &'a [u8],
        scratch: &'a mut Vec<u8>,
    ) -> impl Future<Output = Result<(), FramerError>> + Send + 'a;

    /// Write one frame from an already length-prefixed buffer (4-byte BE
    /// `u32` length + payload). For TCP this writes the buffer directly,
    /// avoiding the memcpy that `write_frame_into` does to prepend the
    /// length prefix. For transports that build their own buffer (WS) the
    /// default impl strips the 4-byte prefix and delegates to
    /// `write_frame_into`.
    ///
    /// `buf` must be `[4-byte BE u32 length][payload bytes]` with
    /// `u32::from_be_bytes(buf[0..4]) == buf.len() - 4`.
    fn write_frame_prereserved<'a>(
        &'a mut self,
        buf: Vec<u8>,
    ) -> impl Future<Output = Result<(), FramerError>> + Send + 'a {
        async move {
            if buf.len() < 4 {
                return Err(FramerError::Decode(
                    "write_frame_prereserved: buffer shorter than 4-byte length prefix".into(),
                ));
            }
            let declared = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            if declared != buf.len() - 4 {
                return Err(FramerError::Decode(format!(
                    "write_frame_prereserved: length prefix {declared} != payload {}",
                    buf.len() - 4
                )));
            }
            self.write_frame_into(&buf[4..], &mut Vec::new()).await
        }
    }
    /// Send a Close frame with the provided status code and reason.
    fn close_with<'a>(
        &'a mut self,
        code: u16,
        reason: &'a str,
    ) -> impl Future<Output = ()> + Send + 'a {
        async move {
            let _ = (code, reason);
            self.shutdown().await
        }
    }
    /// Return the shared heartbeat state when this writer supports it.
    fn heartbeat_state(&self) -> Option<shamir_transport_ws::HeartbeatState> {
        None
    }
    /// Send a heartbeat Ping with its opaque payload.
    fn send_heartbeat<'a>(
        &'a mut self,
        _payload: [u8; 8],
    ) -> impl Future<Output = Result<(), FramerError>> + Send + 'a {
        async { Err(FramerError::Io("heartbeat unsupported".into())) }
    }
    /// Half-close the write side; best-effort, no error reporting.
    fn shutdown<'a>(&'a mut self) -> impl Future<Output = ()> + Send + 'a;

    /// Decompose into directional halves.  After calling this, the whole
    /// framer is consumed; use [`FrameReader`] and [`FrameWriter`] directly.
    fn split(self) -> (Self::Reader, Self::Writer);
}

// --------------------------------------------------------------------------
// TCP + TLS impl
// --------------------------------------------------------------------------

/// Read half of a TCP framer.
pub struct TcpFrameReader<S>(ReadHalf<S>);

/// Write half of a TCP framer.
pub struct TcpFrameWriter<S>(WriteHalf<S>);

impl<S> FrameReader for TcpFrameReader<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        tcp_read_frame_into(&mut self.0, max, buf)
            .await
            .map_err(map_tcp_err)
    }
    async fn read_frame_admitted(
        &mut self,
        max: usize,
        buf: &mut Vec<u8>,
        budget: &RequestBudget,
    ) -> Result<Option<AdmittedRequest>, FramerError> {
        let len = read_frame_len(&mut self.0, max)
            .await
            .map_err(map_tcp_err)?;
        let guard = budget.admit(len).await?;
        let body = read_frame_body(&mut self.0, len, buf);
        if guard.is_none() {
            body.await.map_err(map_tcp_err)?;
        } else {
            // A charged body that trickles must not keep its bytes reserved.
            tokio::time::timeout(budget.timeout(), body)
                .await
                .map_err(|_| FramerError::Io("request body timed out".to_owned()))?
                .map_err(map_tcp_err)?;
        }
        Ok(guard)
    }
    async fn drain_until_eof(&mut self, _max: usize) {
        // Raw byte drain: leftover bytes of a cancelled frame read must
        // never be re-parsed as a frame header.
        let mut buf = [0u8; 8192];
        loop {
            match self.0.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    }
}

impl<S> FrameWriter for TcpFrameWriter<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    fn max_frame(&self) -> usize {
        MAX_FRAME_SIZE_DEFAULT
    }

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        tcp_write_frame_into(&mut self.0, payload, scratch)
            .await
            .map_err(map_tcp_err)
    }
    async fn write_frame_prereserved(&mut self, buf: Vec<u8>) -> Result<(), FramerError> {
        tcp_write_frame_prereserved(&mut self.0, &buf)
            .await
            .map_err(map_tcp_err)
    }
    async fn shutdown(&mut self) {
        let _ = self.0.shutdown().await;
    }
}

/// Framer over a TLS-wrapped TCP stream. Uses `shamir-transport-tcp`'s
/// length-prefix framing.
pub struct TcpFramer<S> {
    r: ReadHalf<S>,
    w: WriteHalf<S>,
    first_frame_by: Option<Instant>,
    on_login: Option<Box<dyn FnOnce() + Send>>,
}

impl<S> TcpFramer<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    /// Split the underlying stream into read/write halves so the framer
    /// can drive read-then-write request loops without holding a single
    /// `&mut` borrow across both directions.
    pub fn new(stream: S) -> Self {
        let (r, w) = split(stream);
        Self {
            r,
            w,
            first_frame_by: None,
            on_login: None,
        }
    }

    /// The first frame must be complete by `deadline`.
    pub fn with_first_frame_deadline(mut self, deadline: Instant) -> Self {
        self.first_frame_by = Some(deadline);
        self
    }

    /// Run `hook` at `split`, which starts the request loop of an
    /// authenticated peer.
    pub fn with_on_login(mut self, hook: impl FnOnce() + Send + 'static) -> Self {
        self.on_login = Some(Box::new(hook));
        self
    }
}

impl<S> Framer for TcpFramer<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    type Reader = TcpFrameReader<S>;
    type Writer = TcpFrameWriter<S>;

    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        let read = tcp_read_frame_into(&mut self.r, max, buf);
        match self.first_frame_by.take() {
            Some(deadline) => timeout_at(deadline, read)
                .await
                .map_err(|_| FramerError::Io("first frame deadline passed".into()))?,
            None => read.await,
        }
        .map_err(map_tcp_err)
    }

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        tcp_write_frame_into(&mut self.w, payload, scratch)
            .await
            .map_err(map_tcp_err)
    }
    async fn write_frame_prereserved(&mut self, buf: Vec<u8>) -> Result<(), FramerError> {
        tcp_write_frame_prereserved(&mut self.w, &buf)
            .await
            .map_err(map_tcp_err)
    }
    async fn shutdown(&mut self) {
        let _ = self.w.shutdown().await;
    }
    fn split(self) -> (Self::Reader, Self::Writer) {
        if let Some(hook) = self.on_login {
            hook();
        }
        (TcpFrameReader(self.r), TcpFrameWriter(self.w))
    }
}

fn map_tcp_err(e: shamir_transport_tcp::framing::FrameError) -> FramerError {
    use shamir_transport_tcp::framing::FrameError;
    match e {
        FrameError::PeerClose => FramerError::PeerClose,
        // Clean EOF at the frame boundary: the peer dropped the connection —
        // indistinguishable from a close for the server's session lifecycle.
        FrameError::PeerEof => FramerError::PeerClose,
        FrameError::TooLarge { actual, max } => FramerError::TooLarge { actual, max },
        other => FramerError::Io(other.to_string()),
    }
}

#[cfg(test)]
#[path = "../../tests/framer/ended_linger_tests.rs"]
mod ended_linger_tests;

// --------------------------------------------------------------------------
// WS impl
// --------------------------------------------------------------------------

/// Read half of a WS framer — wraps `SplitStream<WebSocketStream<S>>`.
pub struct WsFrameReader<S>(
    SplitStream<WebSocketStream<S>>,
    shamir_transport_ws::HeartbeatState,
);

/// Write half of a WS framer — wraps `SplitSink<WebSocketStream<S>, Message>`.
///
/// Shutdown sends a WS `Close` frame via `SinkExt::close`, which is the
/// idiomatic tungstenite way to initiate the WS closing handshake and flush
/// the sink before dropping it.
pub struct WsFrameWriter<S>(
    SplitSink<WebSocketStream<S>, Message>,
    shamir_transport_ws::HeartbeatState,
);

impl<S> FrameReader for WsFrameReader<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        shamir_transport_ws::framing::ws_recv_into_stream_observing(
            &mut self.0,
            max.min(MAX_WS_FRAME_SIZE),
            buf,
            &self.1,
        )
        .await
        .map_err(map_ws_err)
    }
    fn set_reader_parked(&mut self, parked: bool) {
        self.1.reader_parked(parked);
    }
}

impl<S> FrameWriter for WsFrameWriter<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    fn max_frame(&self) -> usize {
        MAX_WS_FRAME_SIZE
    }
    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        _: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        ws_send_sink(&mut self.0, payload).await.map_err(map_ws_err)
    }
    async fn write_frame_prereserved(&mut self, buf: Vec<u8>) -> Result<(), FramerError> {
        ws_send_sink_prereserved(&mut self.0, buf)
            .await
            .map_err(map_ws_err)
    }
    fn heartbeat_state(&self) -> Option<shamir_transport_ws::HeartbeatState> {
        Some(self.1.clone())
    }
    async fn send_heartbeat(&mut self, payload: [u8; 8]) -> Result<(), FramerError> {
        self.0
            .send(Message::Ping(payload.to_vec().into()))
            .await
            .map_err(|e| FramerError::Io(e.to_string()))
    }
    async fn close_with(&mut self, code: u16, reason: &str) {
        let _ = self
            .0
            .send(Message::Close(Some(CloseFrame {
                code: code.into(),
                reason: reason.into(),
            })))
            .await;
        let _ = self.0.close().await;
    }
    async fn shutdown(&mut self) {
        self.close_with(1000, close_reason(1000)).await;
    }
}

/// Framer over a WebSocket stream (native `wss://` or browser `wss://`).
/// Uses `shamir-transport-ws`'s BINARY-message framing — one logical
/// frame per WS message, plus a redundant inner length prefix for
/// defence-in-depth.
pub struct WsFramer<S> {
    ws: WebSocketStream<S>,
    heartbeat: shamir_transport_ws::HeartbeatState,
    pre_auth: Option<PreAuthGate>,
}

impl<S> WsFramer<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    /// Wrap an already-upgraded `WebSocketStream`. The TLS exporter is
    /// deliberately extracted by its caller before upgrade, but the
    /// underlying TLS stream remains reachable through the upgraded WS.
    pub fn new(ws: WebSocketStream<S>) -> Self {
        Self {
            ws,
            heartbeat: Default::default(),
            pre_auth: None,
        }
    }

    /// Like [`Self::new`], for a transport bounded until the login. `split`
    /// starts the request loop of an authenticated peer and lifts the bound.
    pub fn with_pre_auth_gate(ws: WebSocketStream<S>, gate: PreAuthGate) -> Self {
        Self {
            pre_auth: Some(gate),
            ..Self::new(ws)
        }
    }
}

impl<S> Framer for WsFramer<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    type Reader = WsFrameReader<S>;
    type Writer = WsFrameWriter<S>;

    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        // WS framing has its own ceiling; clamp to the smaller of
        // caller-supplied `max` and the WS-layer max so accidental
        // mis-config can't bypass the WS limit.
        shamir_transport_ws::framing::ws_recv_into_stream_observing(
            &mut self.ws,
            max.min(MAX_WS_FRAME_SIZE),
            buf,
            &self.heartbeat,
        )
        .await
        .map_err(map_ws_err)
    }
    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        _: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        // WS already builds its own send buffer (one allocation per
        // message); the scratch is redundant here.
        ws_send_sink(&mut self.ws, payload)
            .await
            .map_err(map_ws_err)
    }
    async fn write_frame_prereserved(&mut self, buf: Vec<u8>) -> Result<(), FramerError> {
        ws_send_sink_prereserved(&mut self.ws, buf)
            .await
            .map_err(map_ws_err)
    }
    async fn send_heartbeat(&mut self, payload: [u8; 8]) -> Result<(), FramerError> {
        self.ws
            .send(Message::Ping(payload.to_vec().into()))
            .await
            .map_err(|e| FramerError::Io(e.to_string()))
    }
    fn heartbeat_state(&self) -> Option<shamir_transport_ws::HeartbeatState> {
        Some(self.heartbeat.clone())
    }
    async fn close_with(&mut self, code: u16, reason: &str) {
        let _ = self
            .ws
            .send(Message::Close(Some(CloseFrame {
                code: code.into(),
                reason: reason.into(),
            })))
            .await;
        let _ = self.ws.close(None).await;
    }
    async fn shutdown(&mut self) {
        self.close_with(1000, close_reason(1000)).await;
    }
    fn split(self) -> (Self::Reader, Self::Writer) {
        if let Some(gate) = &self.pre_auth {
            gate.lift();
        }
        let (w, r) = self.ws.split();
        (
            WsFrameReader(r, self.heartbeat.clone()),
            WsFrameWriter(w, self.heartbeat),
        )
    }
}
fn map_ws_err(e: WsFrameError) -> FramerError {
    match e {
        WsFrameError::PeerClose => FramerError::PeerClose,
        WsFrameError::TooLarge { actual, max } => FramerError::TooLarge { actual, max },
        WsFrameError::Io(io) => match io {
            tokio_tungstenite::tungstenite::Error::Capacity(
                tokio_tungstenite::tungstenite::error::CapacityError::MessageTooLong {
                    size,
                    max_size,
                },
            ) => FramerError::TooLarge {
                actual: size,
                max: max_size,
            },
            tokio_tungstenite::tungstenite::Error::Protocol(_) => {
                FramerError::Decode(io.to_string())
            }
            other => FramerError::Io(other.to_string()),
        },
        WsFrameError::LengthMismatch { declared, actual } => FramerError::Decode(format!(
            "ws length mismatch: declared={declared}, actual={actual}"
        )),
        WsFrameError::NonBinaryMessage(s) => FramerError::UnsupportedData(s),
        WsFrameError::ControlFlood { count, bytes } => FramerError::Decode(format!(
            "ws control-frame flood: {count} frames, {bytes} bytes"
        )),
    }
}

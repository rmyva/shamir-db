//! Raw-server wire client for the NATIVE decode point: a blocking
//! socket that performs the real SCRAM handshake against a live server
//! through the PUBLIC `shamir_connect::client::handshake` API, then
//! exchanges signed request and `ResponseEnvelope` frames, so the test
//! asserts the exact bytes on the wire.
//!
//! # Wire byte layout (one framing rule, two carriers)
//!
//! A NATIVE message is always `[u32 BE len][payload]` — the length
//! prefix the server's native request loop reads. The carrier differs
//! per transport, exactly as the server's `shamir-sync/src/sync/
//! framer.rs` builds/expects it (during auth AND application traffic —
//! `handle_connection` uses the same `Framer` for both):
//!
//! - plain TCP (`TransportKind::Tcp`): the frame IS the wire — write
//!   `[u32 BE len][payload]` raw to the socket (`shamir-transport-tcp`
//!   framing).
//! - native WebSocket (`TransportKind::WebSocket`): each native frame
//!   is carried as exactly ONE RFC6455 BINARY WS message whose body is
//!   again `[u32 BE len][payload]` (the redundant inner prefix of
//!   `shamir-transport-ws` `ws_send_sink`/`ws_recv_into_stream_observing`,
//!   driven by `WsFramer` in `framer.rs`). Client→server frames are
//!   MASKED (RFC6455 requirement; this client masks with four zero
//!   bytes, so payload bytes pass through unchanged); server→client
//!   frames are read with mask unmasking; server PING control frames
//!   are answered with masked PONGs. Handshake frames (auth_init,
//!   challenge, proof, auth_ok) go through the SAME carrier — the
//!   server reads them through the WS framer too.
//!
//! The single helpers [`write_msg`]/[`read_msg`] implement the carrier
//! split; every caller (SCRAM handshake and application requests) uses
//! them, so no code path writes a bare native frame onto the WS.
//!
//! Handshake msgpack is hand-encoded positionally (the server reads
//! struct-positional arrays; the production client sends the same
//! field order: `user, client_nonce, binding_mode, version` for
//! `auth_init`, `[client_proof]` for the proof). Replies are
//! hand-decoded positionally — no serde/rmp dependency is available to
//! this test crate.
//!
//! Every socket wait is bounded by a read/write timeout; the callers
//! additionally wrap the whole raw run in `tokio::time::timeout`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::ClientConfig;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::StreamOwned;
use rustls::{DigitallySignedStruct, Error as RustlsError, SignatureScheme};

use shamir_connect::client::handshake::{
    HandshakeBuilder, ServerAuthOk, ServerChallenge, ServerChallengeV2,
};
use shamir_connect::common::domain_tags::TLS_EXPORTER_LABEL;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::common::wire::ChallengeRotationWire;
use shamir_scram_test_support::{Activation, Binding, HeldSession};

/// Per-read bound; callers also hold a `tokio::time::timeout` around the
/// whole run, so no wait is unbounded.
const IO_TIMEOUT: Duration = Duration::from_secs(60);
/// Native frame ceiling (16 MiB) — a runaway read is a bug, not data.
const MAX_FRAME: usize = 16 * 1024 * 1024;

/// One decoded native reply: the raw response-envelope bytes (for byte
/// assertions) and the `res` body.
pub struct RawReply {
    pub res_envelope_bytes: Vec<u8>,
    pub res: Vec<u8>,
}

enum Socket {
    Plain(TcpStream),
    Tls(Box<StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Socket::Plain(s) => s.read(buf),
            Socket::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Socket::Plain(s) => s.write(buf),
            Socket::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Socket::Plain(s) => s.flush(),
            Socket::Tls(s) => s.flush(),
        }
    }
}

pub struct RawNative {
    socket: Socket,
    /// Native WebSocket transport: WS frames wrap the native frames.
    ws: bool,
    session: HeldSession,
    /// Next connection sequence of a signed request.
    sequence: u64,
}

impl RawNative {
    pub fn connect_plain(addr: SocketAddr) -> Result<Self, String> {
        let tcp = TcpStream::connect(addr).map_err(|e| e.to_string())?;
        bounded(&tcp)?;
        let mut socket = Socket::Plain(tcp);
        let session = handshake(
            &mut socket,
            TransportKind::Tcp,
            BindingMode::None,
            None,
            crate::common::PASSWORD,
            false,
        )?;
        Ok(Self {
            socket,
            ws: false,
            session,
            sequence: 0,
        })
    }

    pub fn connect_ws_tls(addr: SocketAddr) -> Result<Self, String> {
        let mut tcp = TcpStream::connect(addr).map_err(|e| e.to_string())?;
        bounded(&tcp)?;
        // TLS 1.3 with a throwaway verifier (loopback, self-signed) —
        // exporter extraction happens BEFORE the WS upgrade, exactly as
        // in the production dial path.
        let mut conn = rustls::ClientConnection::new(
            std::sync::Arc::new(tls_config()),
            ServerName::try_from("localhost".to_string()).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        conn.complete_io(&mut tcp)
            .map_err(|e| format!("tls handshake: {e}"))?;
        while conn.is_handshaking() {
            conn.complete_io(&mut tcp)
                .map_err(|e| format!("tls handshake: {e}"))?;
        }
        let exporter: [u8; 32] = conn
            .export_keying_material([0u8; 32], TLS_EXPORTER_LABEL, Some(b""))
            .map_err(|e| format!("tls exporter: {e}"))?;
        let mut stream = StreamOwned::new(conn, tcp);
        ws_upgrade(&mut stream)?;
        let mut socket = Socket::Tls(Box::new(stream));
        let session = handshake(
            &mut socket,
            TransportKind::WebSocket,
            BindingMode::TlsExporter,
            Some(exporter),
            crate::common::PASSWORD,
            true,
        )?;
        Ok(Self {
            socket,
            ws: true,
            session,
            sequence: 0,
        })
    }

    /// Send one DB request body under one request id WITHOUT waiting for
    /// its reply. The native frame written is exactly
    /// `prefix || signed frame` whose envelope body is `body`, carried per the
    /// transport (raw on TCP, one masked WS BINARY message on WS).
    /// Pairs with [`Self::recv_frame`]: interleaved traffic (subscription
    /// pushes between requests) is handled by reading frames explicitly
    /// instead of assuming the next frame is the ack.
    pub fn send_request(&mut self, request_id: u32, body: &[u8]) -> Result<(), String> {
        let bytes = self
            .session
            .request_at(self.sequence, request_id, body.to_vec());
        self.sequence += 1;
        write_msg(&mut self.socket, self.ws, &bytes)
    }

    /// Read the next native frame payload (the mux body) without
    /// interpreting it: a `{rid, res|error}` envelope or a named push
    /// map, per the transport carrier. A caller sharing the socket with
    /// subscription pushes classifies frames itself instead of assuming
    /// the next frame is the ack of its last request.
    pub fn recv_frame(&mut self) -> Result<Vec<u8>, String> {
        read_msg(&mut self.socket, self.ws)
    }

    /// Send one DB request body under one request id and return the
    /// decoded reply. The native frame written is exactly
    /// `prefix || signed frame` whose envelope body is `body`, carried per the
    /// transport (raw on TCP, one masked WS BINARY message on WS).
    pub fn request(&mut self, request_id: u32, body: &[u8]) -> Result<RawReply, String> {
        self.send_request(request_id, body)?;
        let envelope_bytes = self.recv_frame()?;
        decode_response_envelope(&envelope_bytes)
    }

    pub fn close(mut self) {
        if self.ws {
            let _ = send_ws_frame(&mut self.socket, &[0, 0, 0, 0]);
        }
        let _ = self.socket.flush();
        let _ = match &mut self.socket {
            Socket::Plain(s) => s.shutdown(std::net::Shutdown::Both),
            Socket::Tls(s) => s.get_ref().shutdown(std::net::Shutdown::Both),
        };
    }
}

fn bounded(stream: &TcpStream) -> Result<(), String> {
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream.set_nodelay(true).map_err(|e| e.to_string())
}

// --- SCRAM handshake ---------------------------------------------------------

/// Run the real SCRAM handshake on `socket` (native framing) and return
/// the activated session.
fn handshake(
    socket: &mut Socket,
    transport: TransportKind,
    binding_mode: BindingMode,
    exporter: Option<[u8; 32]>,
    password: &[u8],
    ws: bool,
) -> Result<HeldSession, String> {
    let username =
        NormalizedUsername::from_raw(crate::common::USERNAME).map_err(|e| e.to_string())?;
    let mut builder =
        HandshakeBuilder::new(username, transport, binding_mode).accept_new_host(true);
    if let Some(exporter) = exporter {
        builder = builder.tls_exporter(exporter);
    }
    let hs = builder.build().map_err(|e| e.to_string())?;

    // auth_init: positional array [user(str), client_nonce(bin),
    // binding_mode(uint), version(uint)] — the exact field order the
    // production client sends. Frame recount: 0x94 (fixarray4) + fixstr
    // user (1 + len) + bin nonce (0xc4 + 1 + 32) + binding_mode (1) +
    // version (1); carried per transport via write_msg. The server speaks
    // handshake v2 only, so the hello states v2.
    let version = ProtocolVersion(2);
    let init = hs.auth_init_version(version);
    let mut frame = Vec::with_capacity(64);
    frame.push(0x94);
    enc_str(&mut frame, &init.user);
    enc_bin(&mut frame, &init.client_nonce);
    frame.push(init.binding_mode);
    frame.push(version.as_u8());
    write_msg(socket, ws, &frame)?;

    // challenge: [salt(bin16), memory_kb(u32), time(u32), parallelism(u32),
    // argon2_version(u8), server_nonce(bin32), server_pub_key(bin32),
    // challenge_sig(bin64), challenge_rotation(bin)]
    let ch_bytes = read_msg(socket, ws)?;
    let challenge = decode_challenge(&ch_bytes)?;

    // Identity before any password-derived work: the v2 challenge carries
    // the server's key and its signature over the challenge transcript.
    hs.verify_challenge_identity(&challenge, UnixNanos::now().as_u64())
        .map_err(|e| e.to_string())?;

    // Argon2id (~50 ms with the fixture's fast KDF tuple).
    let mut password_buf = password.to_vec();
    let (proof, derived, auth_message) = hs
        .process_challenge_version(&challenge.challenge, &mut password_buf, version)
        .map_err(|e| e.to_string())?;
    drop(password_buf);

    // client proof: positional array [client_proof(bin32)]. Frame
    // recount: 0x91 (fixarray1) + 0xc4 + 1 + 32 = 35 bytes; carried per
    // transport via write_msg (WS: one masked BINARY message with the
    // inner native prefix).
    let mut frame = vec![0x91];
    enc_bin(&mut frame, &proof);
    write_msg(socket, ws, &frame)?;

    // auth_ok: [server_signature(bin32), server_pub_key(bin32),
    // identity_sig(bin64), session_id(bin32), expires_at_ns(u64),
    // resumption_ticket(bin), resumption_expires_at_ns(u64),
    // server_query_version(u8)[, rotation_in_progress, kdf_upgrade_required]]
    let ok_bytes = read_msg(socket, ws)?;
    let auth_ok = decode_auth_ok(&ok_bytes)?;
    let success = hs
        .process_auth_ok(&auth_ok, &derived, &auth_message, |_| {})
        .map_err(|e| e.to_string())?;

    let activation = Activation::new(
        &derived.client_key,
        &auth_message,
        success.session_id,
        Binding {
            transport,
            mode: binding_mode,
            exporter: exporter.unwrap_or([0; 32]),
        },
    );
    let challenge = read_msg(socket, ws)?;
    write_msg(socket, ws, &activation.confirm(&challenge))?;
    let grant = read_msg(socket, ws)?;
    Ok(activation.grant(&grant))
}

fn decode_challenge(bytes: &[u8]) -> Result<ServerChallengeV2, String> {
    let mut c = Cursor::new(bytes);
    c.expect_array(9)?;
    let salt = c.read_bin()?;
    let memory_kb = c.read_uint()? as u32;
    let time = c.read_uint()? as u32;
    let parallelism = c.read_uint()? as u32;
    let argon2_version = c.read_uint()? as u8;
    let server_nonce = c.read_bin()?;
    let server_pub_key = c.read_bin()?;
    let challenge_sig = c.read_bin()?;
    let challenge_rotation = c.read_bin()?;
    c.expect_end()?;
    let rotation = if challenge_rotation.is_empty() {
        None
    } else {
        Some(
            ChallengeRotationWire::decode(&challenge_rotation)
                .and_then(ChallengeRotationWire::into_payload)
                .map_err(|e| format!("challenge_rotation: {e}"))?,
        )
    };
    Ok(ServerChallengeV2 {
        challenge: ServerChallenge {
            salt: salt
                .try_into()
                .map_err(|v: Vec<u8>| format!("salt {}", v.len()))?,
            kdf_params: KdfParams {
                memory_kb,
                time,
                parallelism,
                argon2_version,
            },
            server_nonce: server_nonce
                .try_into()
                .map_err(|v: Vec<u8>| format!("server_nonce {}", v.len()))?,
        },
        server_pub_key: Some(
            server_pub_key
                .try_into()
                .map_err(|v: Vec<u8>| format!("server_pub_key {}", v.len()))?,
        ),
        challenge_sig: Some(
            challenge_sig
                .try_into()
                .map_err(|v: Vec<u8>| format!("challenge_sig {}", v.len()))?,
        ),
        challenge_rotation: rotation,
    })
}

fn decode_auth_ok(bytes: &[u8]) -> Result<ServerAuthOk, String> {
    let mut c = Cursor::new(bytes);
    let fields = c.read_array_len()?;
    if fields < 8 {
        return Err(format!("auth_ok has {fields} fields, need at least 8"));
    }
    let server_signature: [u8; 32] = c
        .read_bin()?
        .try_into()
        .map_err(|v: Vec<u8>| format!("server_signature {}", v.len()))?;
    let server_pub_key: [u8; 32] = c
        .read_bin()?
        .try_into()
        .map_err(|v: Vec<u8>| format!("server_pub_key {}", v.len()))?;
    let identity_sig: [u8; 64] = c
        .read_bin()?
        .try_into()
        .map_err(|v: Vec<u8>| format!("identity_sig {}", v.len()))?;
    let session_id: [u8; 32] = c
        .read_bin()?
        .try_into()
        .map_err(|v: Vec<u8>| format!("session_id {}", v.len()))?;
    let expires_at_ns = c.read_uint()?;
    let _resumption_ticket = c.read_bin()?;
    let _resumption_expires_at_ns = c.read_uint()?;
    let _server_query_version = read_query_version_slot(&mut c)?;
    // Optional rotation / KDF-upgrade hints and the `dictionaries` tail
    // member (field-id-dictionary-delivery §1: the wire frame is a fixed
    // 11-slot positional array; every slot past 8 is skipped whole).
    for _ in 8..fields {
        c.skip_value(SKIP_DEPTH_FLOOR)?;
    }
    c.expect_end()?;
    Ok(ServerAuthOk {
        server_signature,
        server_pub_key,
        identity_sig,
        session_id,
        expires_at_ns,
        resumption_ticket: None,
        resumption_expires_at_ns: None,
        rotation_in_progress: None,
        kdf_upgrade_required: None,
    })
}

/// The version slot of a grant-style frame: legacy/absent servers send a
/// scalar; announcing servers send the fixarray `[min, max]` (0x92).
/// Accept both so a simulated server may announce.
fn read_query_version_slot(c: &mut Cursor<'_>) -> Result<(u8, Option<u8>), String> {
    let start = c.pos;
    let marker = c.byte()?;
    if marker == 0x92 {
        let min = c.read_uint()? as u8;
        let max = c.read_uint()? as u8;
        return Ok((max, Some(min)));
    }
    c.pos = start;
    Ok((c.read_uint()? as u8, None))
}

/// Depth floor handed to [`Cursor::skip_value`] when draining `auth_ok`
/// tail slots. Generous enough for the deepest frame the server can
/// emit (snapshot maps × entry pairs); the walker still refuses
/// runaway nesting.
const SKIP_DEPTH_FLOOR: usize = 16;

/// Decode-point wrapper for the raw walker unit test in
/// `wire_matrix::walker`: parses a full `auth_ok` frame end-to-end
/// (empty tail allowed, nothing trailing).
pub(crate) fn decode_auth_ok_frame(bytes: &[u8]) -> Result<(), String> {
    decode_auth_ok(bytes).map(|_| ())
}

/// `wire_decode`-shaped reply: the named `{rid, res}` envelope produced
/// by the native request loop.
fn decode_response_envelope(bytes: &[u8]) -> Result<RawReply, String> {
    let envelope = shamir_connect::common::envelope::ResponseEnvelope::from_msgpack(bytes)
        .map_err(|e| format!("response envelope decode: {e}"))?;
    Ok(RawReply {
        res_envelope_bytes: bytes.to_vec(),
        res: envelope.res,
    })
}

// --- framing -----------------------------------------------------------------
//
// ONE carrier rule, ONE helper pair. A native message is
// `[u32 BE len][payload]` in BOTH carriers; only the carrier differs:
//
// - TCP: `write_msg` puts the 4-byte BE prefix + payload on the socket
//   (`[u32 len][payload]`, `shamir-transport-tcp` shape).
// - WS: `write_msg` wraps the SAME `prefix || payload` bytes in one
//   MASKED BINARY WS frame (mask = four zero bytes: XOR 0 is the
//   identity, so the server unmasks to exactly the native frame). The
//   server's WS framer (`shamir-sync/src/sync/framer.rs` `WsFramer` →
//   `ws_recv_into_stream_observing`) reads one BINARY message and then
//   validates the inner prefix — including during the SCRAM handshake.
//   Frame-header recount (short form, len ≤ 125): 1 byte opcode
//   (0x82 = FIN|binary) + 1 byte length/mask-flag (0x80|len) + 4 mask
//   bytes = 6 header bytes before the native frame.

/// Write one native message (`prefix || payload` on the wire) through
/// the transport-appropriate carrier. See the module and section docs.
fn write_msg(socket: &mut Socket, ws: bool, payload: &[u8]) -> Result<(), String> {
    let mut framed = Vec::with_capacity(4 + payload.len());
    // Test payloads are far below 4 GiB; the cast cannot truncate here.
    framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    framed.extend_from_slice(payload);
    if ws {
        send_ws_frame(socket, &framed)
    } else {
        socket.write_all(&framed).map_err(|e| e.to_string())
    }
}

/// Read one native message payload through the transport-appropriate
/// carrier: raw `[u32 len][payload]` on TCP; one BINARY WS message with
/// the inner prefix validated (and stripped) on WS. Control frames are
/// skipped inside [`read_ws_message`].
fn read_msg(socket: &mut Socket, ws: bool) -> Result<Vec<u8>, String> {
    if !ws {
        return read_native_frame(socket);
    }
    let message = read_ws_message(socket)?;
    if message.len() < 4 {
        return Err("ws native frame shorter than length prefix".into());
    }
    let declared = u32::from_be_bytes([message[0], message[1], message[2], message[3]]) as usize;
    if declared != message.len() - 4 {
        return Err(format!(
            "ws native length prefix mismatch: {declared} vs {}",
            message.len() - 4
        ));
    }
    Ok(message[4..].to_vec())
}

fn read_native_frame(socket: &mut Socket) -> Result<Vec<u8>, String> {
    let mut prefix = [0u8; 4];
    socket
        .read_exact(&mut prefix)
        .map_err(|e| format!("read frame prefix: {e}"))?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len > MAX_FRAME {
        return Err(format!("frame too large: {len}"));
    }
    let mut payload = vec![0u8; len];
    socket
        .read_exact(&mut payload)
        .map_err(|e| format!("read frame body: {e}"))?;
    Ok(payload)
}

// --- WebSocket layer (native ws transport only) ------------------------------

fn ws_upgrade(stream: &mut StreamOwned<rustls::ClientConnection, TcpStream>) -> Result<(), String> {
    let request = "GET /shamir/v1 HTTP/1.1\r\n\
                   Host: localhost\r\n\
                   Connection: Upgrade\r\n\
                   Upgrade: websocket\r\n\
                   Sec-WebSocket-Version: 13\r\n\
                   Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\
                   Sec-WebSocket-Protocol: shamir-v1\r\n\
                   \r\n";
    stream
        .write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;
    // Byte-at-a-time so any frame bytes past the head stay in the rustls
    // buffer (a bulk read would swallow them).
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream
            .read_exact(&mut byte)
            .map_err(|e| format!("read ws upgrade head: {e}"))?;
        head.push(byte[0]);
        if head.len() >= 4 && head[head.len() - 4..] == *b"\r\n\r\n" {
            break;
        }
        assert!(head.len() < 64 * 1024, "runaway ws upgrade head");
    }
    let head = String::from_utf8_lossy(&head).to_string();
    assert!(
        head.starts_with("HTTP/1.1 101"),
        "expected 101 switching protocols, got: {head}"
    );
    Ok(())
}

/// Read the next WS BINARY message (skipping control frames, answering
/// server pings), returning the full message payload.
fn read_ws_message(socket: &mut Socket) -> Result<Vec<u8>, String> {
    loop {
        let mut header = [0u8; 2];
        socket
            .read_exact(&mut header)
            .map_err(|e| format!("read ws frame header: {e}"))?;
        let opcode = header[0] & 0x0f;
        let masked = header[1] & 0x80 != 0;
        assert!(!masked, "server ws frames must not be masked");
        let short = (header[1] & 0x7f) as usize;
        let len = match short {
            126 => {
                let mut ext = [0u8; 2];
                socket.read_exact(&mut ext).map_err(|e| e.to_string())?;
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                socket.read_exact(&mut ext).map_err(|e| e.to_string())?;
                usize::try_from(u64::from_be_bytes(ext)).map_err(|e| e.to_string())?
            }
            other => other,
        };
        assert!(len <= MAX_FRAME, "ws frame exceeds the wire cap");
        let mut mask = [0u8; 4];
        if masked {
            socket.read_exact(&mut mask).map_err(|e| e.to_string())?;
        }
        let mut payload = vec![0u8; len];
        socket
            .read_exact(&mut payload)
            .map_err(|e| format!("read ws frame payload: {e}"))?;
        if masked {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        match opcode {
            0x2 => return Ok(payload),
            0x8 => return Err("ws connection closed by server".into()),
            0x9 => {
                // Server PING -> masked PONG (same payload, zero mask).
                let mut pong = vec![0x8A];
                enc_len(&mut pong, len, 0x80);
                pong.extend_from_slice(&[0; 4]);
                pong.extend_from_slice(&payload);
                socket.write_all(&pong).map_err(|e| e.to_string())?;
            }
            _ => {}
        }
    }
}

/// Send one masked client→server WS BINARY frame. The mask is four zero
/// bytes (XOR with 0 leaves the payload as written).
fn send_ws_frame(socket: &mut Socket, payload: &[u8]) -> Result<(), String> {
    let mut frame = vec![0x82]; // FIN + binary
    enc_len(&mut frame, payload.len(), 0x80);
    frame.extend_from_slice(&[0; 4]);
    frame.extend_from_slice(payload);
    socket.write_all(&frame).map_err(|e| e.to_string())
}

fn enc_len(frame: &mut Vec<u8>, len: usize, mask_flag: u8) {
    if len <= 125 {
        frame.push(mask_flag | len as u8);
    } else if len <= 65_535 {
        frame.push(mask_flag | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(mask_flag | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
}

// --- minimal msgpack writers / readers ---------------------------------------

fn enc_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    assert!(bytes.len() <= 31, "test usernames stay in fixstr range");
    out.push(0xa0 | bytes.len() as u8);
    out.extend_from_slice(bytes);
}

fn enc_bin(out: &mut Vec<u8>, bytes: &[u8]) {
    assert!(bytes.len() <= 255, "test bins stay in bin8 range");
    out.push(0xc4);
    out.push(bytes.len() as u8);
    out.extend_from_slice(bytes);
}

/// Minimal positional msgpack reader over a fixed byte slice.
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.bytes.len() {
            return Err(format!(
                "msgpack cursor overrun at {} of {}",
                self.pos,
                self.bytes.len()
            ));
        }
        let out = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn read_array_len(&mut self) -> Result<usize, String> {
        let b = self.byte()?;
        if b & 0xf0 == 0x90 {
            return Ok((b & 0x0f) as usize);
        }
        if b == 0xdc {
            return Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize);
        }
        if b == 0xdd {
            return Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize);
        }
        Err(format!("not an array header: 0x{b:02x}"))
    }

    fn expect_array(&mut self, len: usize) -> Result<(), String> {
        let got = self.read_array_len()?;
        assert_eq!(got, len, "array arity");
        Ok(())
    }

    fn read_bin(&mut self) -> Result<Vec<u8>, String> {
        let b = self.byte()?;
        let len = match b {
            0xc4 => u32::from(self.byte()?),
            0xc5 => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as u32,
            0xc6 => u32::from_be_bytes(self.take(4)?.try_into().unwrap()),
            other => return Err(format!("not a bin header: 0x{other:02x}")),
        };
        Ok(self.take(len as usize)?.to_vec())
    }

    fn read_uint(&mut self) -> Result<u64, String> {
        let b = self.byte()?;
        match b {
            0x00..=0x7f => Ok(u64::from(b)),
            0xcc => Ok(u64::from(self.byte()?)),
            0xcd => Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()).into()),
            0xce => Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()).into()),
            0xcf => Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap())),
            other => Err(format!("not a uint: 0x{other:02x}")),
        }
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), String> {
        if depth == 0 {
            return Err("msgpack skip depth bound exceeded".to_string());
        }
        let b = self.byte()?;
        match b {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => Ok(()),
            // float 32 / float 64
            0xca | 0xcb => {
                self.take(if b == 0xca { 4 } else { 8 })?;
                Ok(())
            }
            // uint 8/16/32/64 and int 8/16/32/64: 1 << (marker & 3) bytes
            0xcc..=0xd3 => {
                self.take(1 << (b & 0x03))?;
                Ok(())
            }
            0xa0..=0xbf | 0xd9 | 0xda | 0xdb | 0xc4 | 0xc5 | 0xc6 => {
                let len = match b {
                    0xa0..=0xbf => (b & 0x1f) as usize,
                    0xd9 => u32::from(self.byte()?) as usize,
                    0xda => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize,
                    0xdb | 0xc6 => u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize,
                    0xc4 => u32::from(self.byte()?) as usize,
                    _ => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize,
                };
                self.take(len)?;
                Ok(())
            }
            // fixext 1/2/4/8/16 and ext 8/16/32: type byte + payload
            0xd4..=0xd8 | 0xc7 | 0xc8 | 0xc9 => {
                let len = match b {
                    0xd4 => 1,
                    0xd5 => 2,
                    0xd6 => 4,
                    0xd7 => 8,
                    0xd8 => 16,
                    0xc7 => u32::from(self.byte()?) as usize,
                    0xc8 => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize,
                    _ => u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize,
                };
                self.byte()?;
                self.take(len)?;
                Ok(())
            }
            0x90..=0x9f => {
                for _ in 0..(b & 0x0f) {
                    self.skip_value(depth - 1)?;
                }
                Ok(())
            }
            0xdc | 0xdd => {
                let len = if b == 0xdc {
                    u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize
                } else {
                    u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize
                };
                for _ in 0..len {
                    self.skip_value(depth - 1)?;
                }
                Ok(())
            }
            // fixmap / map16 / map32 — the `RepoDictionarySnapshot`
            // dictionaries tail arrives as a list of 6-entry fixmaps.
            0x80..=0x8f | 0xde | 0xdf => {
                let len = match b {
                    0x80..=0x8f => (b & 0x0f) as usize,
                    0xde => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize,
                    _ => u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize,
                };
                for _ in 0..len {
                    self.skip_value(depth - 1)?; // key
                    self.skip_value(depth - 1)?; // value
                }
                Ok(())
            }
            _ => Err(format!("unsupported msgpack byte 0x{b:02x}")),
        }
    }

    fn expect_end(&self) -> Result<(), String> {
        if self.pos != self.bytes.len() {
            return Err(format!(
                "{} trailing bytes after msgpack value",
                self.bytes.len() - self.pos
            ));
        }
        Ok(())
    }
}

// --- TLS ---------------------------------------------------------------------

/// Loopback-only trust-on-everything verifier: the raw client connects to
/// the test fixture's self-signed certificate and the SCRAM handshake
/// itself pins the server identity (`process_auth_ok` verifies the
/// Ed25519 identity signature and the server signature).
#[derive(Debug)]
struct AcceptAll;

impl ServerCertVerifier for AcceptAll {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ED25519,
        ]
    }
}

fn tls_config() -> ClientConfig {
    ClientConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS13 protocol version")
        .dangerous()
        .with_custom_certificate_verifier(std::sync::Arc::new(AcceptAll))
        .with_no_client_auth()
}

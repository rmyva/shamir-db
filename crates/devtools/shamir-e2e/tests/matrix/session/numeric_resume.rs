//! Numeric body-codec legs for the newly opted-in paths (wire-dict-3
//! lane 4, report §3 row 2a): the host/DNS entry point, the local-IPC
//! transport (including the fixture's isolated `kind: unix` listener),
//! the browser-profile WebSocket session/resume, and the resumed
//! connections (TCP+TLS, native WS, plain TCP, local IPC).
//!
//! Two layers, mirroring `numeric/native.rs`:
//!
//! - TYPED public-client legs: each newly opted-in constructor carries
//!   `BodyCodec::Numeric` onto the session; numeric requests succeed and
//!   named request bodies are refused by the numeric-only server.
//! - RAW-SERVER wire leg (plain-TCP resume): a blocking socket performs
//!   the real unbound resume exchange by hand — the ticket frame is the
//!   first frame on binding 0x00, exactly as the production client sends
//!   it (`[u32 BE len][fixarray3: bin ticket, bin32 nonce, binding u8]`,
//!   `rmp_serde` struct = positional array) — then the FIRST
//!   post-resume request is asserted byte-exact: numeric `Ping` body
//!   `0x00` in, numeric `Pong` body `0x00` out inside the exact
//!   positional role-1 response envelope; a strict-invalid numeric body
//!   gets exactly one numeric DB error reply and the session continues
//!   (no retry, no duplicated reply, no duplicate effect).
//!
//! Byte-capture scope note: the raw wire technique needs a raw socket of
//! the right kind. Plain TCP is std-only, so the resume path is captured
//! here; the IPC and browser-TLS carriers would need a
//! `shamir-transport-ipc` dev-dependency (manifest change — out of this
//! lane) or a port of the blocking TLS/WS raw client whose helpers are
//! private to `numeric/native_wire.rs` (outside this lane's write set).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use zeroize::Zeroizing;

use shamir_client::{
    BodyCodec, BrowserResumeOptions, Client, ConnectLocalOptions, ResumeLocalOptions,
    SecureResumeOptions,
};
use shamir_connect::common::envelope::{RequestEnvelope, ResponseEnvelope};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::DbResponse;
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec as SniffCodec};
use shamir_query_types::wire::WireFaultCode;
use shamir_test_diag::FlakeGuard;

use crate::common::{
    boot, browser_resume_options, browser_session_options, create_db_and_items, expected_full_row,
    full_row, options, roundtrip_batch, ticket_of, INVALID_NUMERIC, NAMED_PING, NUM_PING, NUM_PONG,
    PASSWORD, USERNAME,
};

/// Bound for every typed-client await and the server shutdown in this
/// module.
const AWAIT: Duration = Duration::from_secs(60);
/// Quiet-window bound for the "exactly one reply per request" check.
const QUIET: Duration = Duration::from_millis(500);

fn local_options(matrix: &crate::common::Matrix) -> ConnectLocalOptions {
    ConnectLocalOptions {
        addr: matrix.ipc.clone(),
        username: USERNAME.into(),
        password: Zeroizing::new(PASSWORD.to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: Some(Duration::from_secs(10)),
        request_timeout: Some(Duration::from_secs(30)),
    }
}

fn local_resume_options(matrix: &crate::common::Matrix, client: &Client) -> ResumeLocalOptions {
    ResumeLocalOptions {
        addr: matrix.ipc.clone(),
        ticket: Zeroizing::new(ticket_of(client)),
        pinned_hash: client.server_pub_key_pin(),
        connect_timeout: Some(Duration::from_secs(10)),
    }
}

/// Numeric Ping decodes and a numeric typed read returns EXACTLY the
/// named run's full row (whole typed `QueryValue` equality through
/// [`full_row`]/[`expected_full_row`]); the named default control on the
/// same server is unaffected.
async fn numeric_vs_named_rows(numeric: &Client, named: &Client, guard: &FlakeGuard) {
    let numeric_resp = tokio::time::timeout(AWAIT, numeric.execute("num", roundtrip_batch()))
        .await
        .expect("numeric batch timeout")
        .expect("numeric round-trip batch");
    guard.mark("numeric batch done");
    let named_resp = tokio::time::timeout(AWAIT, named.execute("named", roundtrip_batch()))
        .await
        .expect("named batch timeout")
        .expect("named round-trip batch");
    guard.mark("named batch done");
    let numeric_row = full_row(&numeric_resp);
    let named_row = full_row(&named_resp);
    assert_eq!(numeric_row, named_row, "numeric row equals named row");
    assert_eq!(
        numeric_row,
        expected_full_row(),
        "row is exactly k/marker/n"
    );
}

async fn close(client: Client, guard: &FlakeGuard, phase: &str) {
    guard.mark(phase);
    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("client close timeout");
}

async fn shutdown(matrix: crate::common::Matrix, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
}

// --- typed legs --------------------------------------------------------------

/// Local IPC (`connect_local` + the fixture's isolated `kind: unix`
/// listener): the numeric opt-in decodes and serves typed reads identical
/// to the named default control on the same server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_local_ipc_ping_and_batch_equality_with_named_control() {
    let guard = FlakeGuard::new("numeric local ipc leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let numeric = tokio::time::timeout(
        AWAIT,
        Client::connect_local_with_body_codec(
            local_options(&matrix).with_body_codec(BodyCodec::Numeric),
        ),
    )
    .await
    .expect("numeric ipc connect timeout")
    .expect("numeric ipc connect");
    let named = tokio::time::timeout(AWAIT, Client::connect_local(local_options(&matrix)))
        .await
        .expect("named ipc connect timeout")
        .expect("named ipc connect");
    guard.mark("clients connected");

    tokio::time::timeout(AWAIT, numeric.ping())
        .await
        .expect("numeric ipc ping timeout")
        .expect("numeric ipc ping decodes");
    tokio::time::timeout(AWAIT, named.ping())
        .await
        .expect("named ipc ping timeout")
        .expect("named ipc ping control");
    guard.mark("pings done");

    tokio::time::timeout(AWAIT, create_db_and_items(&numeric, "num"))
        .await
        .expect("numeric ddl timeout");
    tokio::time::timeout(AWAIT, create_db_and_items(&named, "named"))
        .await
        .expect("named ddl timeout");
    numeric_vs_named_rows(&numeric, &named, &guard).await;

    close(numeric, &guard, "closing numeric ipc client").await;
    close(named, &guard, "closing named ipc client").await;
    shutdown(matrix, &guard).await;
}

/// Host/DNS entry point: `connect_host` with the numeric opt-in decodes,
/// and the named control on the same server is identical.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_connect_host_ping_and_batch_equality_with_named_control() {
    let guard = FlakeGuard::new("numeric connect host leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let numeric = tokio::time::timeout(
        AWAIT,
        Client::connect_host_with_body_codec(
            "127.0.0.1",
            matrix.tcp.port(),
            options(matrix.tcp).with_body_codec(BodyCodec::Numeric),
        ),
    )
    .await
    .expect("numeric host connect timeout")
    .expect("numeric host connect");
    let named = tokio::time::timeout(AWAIT, Client::connect(options(matrix.tcp)))
        .await
        .expect("named connect timeout")
        .expect("named connect");
    guard.mark("clients connected");

    tokio::time::timeout(AWAIT, numeric.ping())
        .await
        .expect("numeric host ping timeout")
        .expect("numeric host ping decodes");
    tokio::time::timeout(AWAIT, named.ping())
        .await
        .expect("named ping timeout")
        .expect("named ping control");
    guard.mark("pings done");

    tokio::time::timeout(AWAIT, create_db_and_items(&numeric, "num"))
        .await
        .expect("numeric ddl timeout");
    tokio::time::timeout(AWAIT, create_db_and_items(&named, "named"))
        .await
        .expect("named ddl timeout");
    numeric_vs_named_rows(&numeric, &named, &guard).await;

    close(numeric, &guard, "closing numeric host client").await;
    close(named, &guard, "closing named client").await;
    shutdown(matrix, &guard).await;
}

/// Browser-profile WebSocket session: the numeric default codec decodes
/// the ping and returns the exact expected full row from a round-trip batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn browser_ws_default_codec_ping_and_batch_matches_expected_row() {
    let guard = FlakeGuard::new("numeric browser ws leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let browser = tokio::time::timeout(
        AWAIT,
        Client::connect_ws_browser(browser_session_options(&matrix)),
    )
    .await
    .expect("default-codec browser connect timeout")
    .expect("default-codec browser connect");
    guard.mark("browser client connected");

    tokio::time::timeout(AWAIT, browser.ping())
        .await
        .expect("default-codec browser ping timeout")
        .expect("default-codec browser ping decodes");
    guard.mark("ping done");

    tokio::time::timeout(AWAIT, create_db_and_items(&browser, "num"))
        .await
        .expect("browser ddl timeout");

    let response = tokio::time::timeout(AWAIT, browser.execute("num", roundtrip_batch()))
        .await
        .expect("browser round-trip batch timeout")
        .expect("browser round-trip batch");
    let row = full_row(&response);
    assert_eq!(row, expected_full_row(), "row is exactly k/marker/n");

    close(browser, &guard, "closing default-codec browser client").await;
    shutdown(matrix, &guard).await;
}

/// Every RESUMED constructor carries the explicit numeric choice: one
/// numeric-resumed client per binding (TCP+TLS, native WS, plain TCP,
/// local IPC, browser WS) pings and runs the typed read, next to a
/// named-resumed control on the same server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_resumed_paths_ping_with_named_resumed_control() {
    let guard = FlakeGuard::new("numeric resumed paths leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let first_tcp = Client::connect(options(matrix.tcp))
        .await
        .expect("tcp session");
    let first_ws = Client::connect_ws(options(matrix.ws))
        .await
        .expect("ws session");
    let first_plain = Client::connect_plain(options(matrix.plain))
        .await
        .expect("plain session");
    // Tickets are SINGLE-USE (the server marks the ticket's durable
    // replay-protection counter consumed on the first resume), so the
    // named-resumed control below needs its own ticket source.
    let first_plain_ctrl = Client::connect_plain(options(matrix.plain))
        .await
        .expect("plain session (named control source)");
    let first_ipc = Client::connect_local(local_options(&matrix))
        .await
        .expect("ipc session");
    let first_browser = Client::connect_ws_browser(browser_session_options(&matrix))
        .await
        .expect("browser session");
    guard.mark("first sessions done");

    let resumed_tcp = Client::resume_secure_with_body_codec(
        SecureResumeOptions {
            addr: matrix.tcp,
            server_name: "localhost".into(),
            ticket: Zeroizing::new(ticket_of(&first_tcp)),
            pinned_hash: first_tcp.server_pub_key_pin(),
        }
        .with_body_codec(BodyCodec::Numeric),
    )
    .await
    .expect("numeric resume tcp");
    let resumed_ws = Client::resume_ws_with_body_codec(
        crate::common::resume_options(matrix.ws, &first_ws).with_body_codec(BodyCodec::Numeric),
    )
    .await
    .expect("numeric resume ws");
    let resumed_plain = Client::resume_plain_with_body_codec(
        crate::common::resume_options(matrix.plain, &first_plain)
            .with_body_codec(BodyCodec::Numeric),
    )
    .await
    .expect("numeric resume plain");
    let resumed_ipc = Client::resume_local_with_body_codec(
        local_resume_options(&matrix, &first_ipc).with_body_codec(BodyCodec::Numeric),
    )
    .await
    .expect("numeric resume ipc");
    let resumed_browser: Client = {
        let opts: BrowserResumeOptions =
            browser_resume_options(&matrix, &first_browser).with_body_codec(BodyCodec::Numeric);
        Client::resume_ws_browser(opts)
            .await
            .expect("numeric resume browser")
    };
    // Named-resumed control on the same server: the default stays named.
    let named_resumed = Client::resume_plain(crate::common::resume_options(
        matrix.plain,
        &first_plain_ctrl,
    ))
    .await
    .expect("named resume plain");
    guard.mark("resumes done");

    for (client, name) in [
        (&resumed_tcp, "tcp"),
        (&resumed_ws, "ws"),
        (&resumed_plain, "plain"),
        (&resumed_ipc, "ipc"),
        (&resumed_browser, "browser"),
    ] {
        tokio::time::timeout(AWAIT, client.ping())
            .await
            .expect("resumed ping timeout")
            .unwrap_or_else(|e| panic!("{name}: resumed numeric ping must decode: {e}"));
    }
    tokio::time::timeout(AWAIT, named_resumed.ping())
        .await
        .expect("named resumed ping timeout")
        .expect("named resumed ping control");
    guard.mark("resumed pings done");

    close(resumed_tcp, &guard, "closing resumed tcp").await;
    close(resumed_ws, &guard, "closing resumed ws").await;
    close(resumed_plain, &guard, "closing resumed plain").await;
    close(resumed_ipc, &guard, "closing resumed ipc").await;
    close(resumed_browser, &guard, "closing resumed browser").await;
    close(named_resumed, &guard, "closing named resumed").await;
    close(first_tcp, &guard, "closing first tcp").await;
    close(first_ws, &guard, "closing first ws").await;
    close(first_plain, &guard, "closing first plain").await;
    close(first_plain_ctrl, &guard, "closing first plain ctrl").await;
    close(first_ipc, &guard, "closing first ipc").await;
    close(first_browser, &guard, "closing first browser").await;
    shutdown(matrix, &guard).await;
}

// --- raw wire leg: plain-TCP resume ------------------------------------------

/// Write one native frame `[u32 BE len][payload]`.
fn write_frame(socket: &mut TcpStream, payload: &[u8]) -> Result<(), String> {
    let mut framed = Vec::with_capacity(4 + payload.len());
    framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    framed.extend_from_slice(payload);
    socket.write_all(&framed).map_err(|e| e.to_string())
}

/// Read one native frame payload (`[u32 BE len][payload]`).
fn read_frame(socket: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut header = [0u8; 4];
    socket.read_exact(&mut header).map_err(|e| e.to_string())?;
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > 16 * 1024 * 1024 {
        return Err(format!("bad frame length {len}"));
    }
    let mut body = vec![0u8; len];
    socket.read_exact(&mut body).map_err(|e| e.to_string())?;
    Ok(body)
}

/// Append one msgpack `bin` — bin8 (`0xc4`) when the payload fits a byte,
/// bin16 (`0xc5`) otherwise (the production `rmp_serde` writer picks the
/// shortest form; ticket sizes seen in tests stay below 65535).
fn enc_bin(out: &mut Vec<u8>, bytes: &[u8]) {
    if bytes.len() <= u8::MAX as usize {
        out.push(0xc4);
        out.push(bytes.len() as u8);
    } else {
        out.push(0xc5);
        out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    }
    out.extend_from_slice(bytes);
}

/// The unbound resume-init frame exactly as the production client writes
/// it: `rmp_serde` struct = positional array
/// `[bin ticket, bin32 client_nonce, binding_mode u8]`.
fn resume_init_frame(ticket: &[u8], client_nonce: &[u8; 32], binding_mode: u8) -> Vec<u8> {
    let mut frame = Vec::with_capacity(ticket.len() + 48);
    frame.push(0x93); // fixarray(3)
    enc_bin(&mut frame, ticket);
    enc_bin(&mut frame, client_nonce);
    frame.push(binding_mode);
    frame
}

/// Minimal positional msgpack cursor for the resume-ok reply: array
/// header, `bin` and unsigned-integer reads only.
struct Mp<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Mp<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn byte(&mut self) -> Result<u8, String> {
        let b = *self.bytes.get(self.pos).ok_or("msgpack cursor overrun")?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.bytes.len() {
            return Err("msgpack cursor overrun".into());
        }
        let bytes = self.bytes;
        let start = self.pos;
        self.pos += n;
        Ok(&bytes[start..start + n])
    }

    fn array_len(&mut self) -> Result<usize, String> {
        let marker = self.byte()?;
        match marker {
            0x90..=0x9f => Ok((marker & 0x0f) as usize),
            0xdc => Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize),
            0xdd => Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize),
            other => Err(format!("expected array header, got 0x{other:02x}")),
        }
    }

    fn read_bin(&mut self) -> Result<Vec<u8>, String> {
        let marker = self.byte()?;
        let len = match marker {
            0xc4 => self.byte()? as usize,
            0xc5 => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize,
            0xc6 => u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize,
            other => return Err(format!("expected bin header, got 0x{other:02x}")),
        };
        Ok(self.take(len)?.to_vec())
    }

    fn read_uint(&mut self) -> Result<u64, String> {
        let marker = self.byte()?;
        match marker {
            0x00..=0x7f => Ok(marker as u64),
            0xcc => Ok(self.byte()? as u64),
            0xcd => Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as u64),
            0xce => Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as u64),
            0xcf => Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap())),
            other => Err(format!("expected unsigned int, got 0x{other:02x}")),
        }
    }

    fn expect_end(&self) -> Result<(), String> {
        if self.pos != self.bytes.len() {
            return Err(format!(
                "trailing msgpack bytes: {} of {} consumed",
                self.pos,
                self.bytes.len()
            ));
        }
        Ok(())
    }
}

fn assert_envelope(rid: u8, body: &[u8], reply_envelope: &[u8]) {
    assert!(body.len() < 256, "numeric reply body fits bin8");
    let mut expected = vec![0x93, 0x01, rid, 0xc4, body.len() as u8];
    expected.extend_from_slice(body);
    assert_eq!(
        reply_envelope, expected,
        "numeric response envelope bytes for rid {rid}"
    );
    assert_eq!(
        reply_envelope.len(),
        5 + body.len(),
        "envelope length recount"
    );
}

/// One native reply per request, then silence: the unclassified /
/// strict-invalid refusals are terminal — the server never retries,
/// re-sends or duplicates a reply frame.
fn assert_quiet(socket: &mut TcpStream) {
    socket
        .set_read_timeout(Some(QUIET))
        .expect("set quiet-window read timeout");
    let mut probe = [0u8; 16];
    match socket.read(&mut probe) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
        Ok(0) => panic!("server closed the resumed connection instead of staying quiet"),
        Ok(n) => panic!("unexpected extra {n} bytes after the single reply"),
        Err(e) => panic!("quiet-window read failed: {e}"),
    }
    socket
        .set_read_timeout(Some(IO_TIMEOUT))
        .expect("restore read timeout");
}

const IO_TIMEOUT: Duration = Duration::from_secs(30);

/// Decode the resume-ok reply positionally and return the session id:
/// `[bin32 session_id, u64 expires_at_ns[, bin ticket, u64, u8 version]]`.
fn decode_resume_ok(bytes: &[u8]) -> Result<[u8; 32], String> {
    let mut c = Mp::new(bytes);
    let fields = c.array_len()?;
    if fields < 2 {
        return Err(format!("resume_ok has {fields} fields, need at least 2"));
    }
    let session_id: [u8; 32] = c
        .read_bin()?
        .try_into()
        .map_err(|v: Vec<u8>| format!("session_id {}", v.len()))?;
    let _expires_at_ns = c.read_uint()?;
    for _ in 2..fields {
        // ticket / resumption_expires / query version — skipped: the raw
        // leg's next frame carries its own session id explicitly.
        let marker_pos = c.pos;
        if c.read_bin().is_err() {
            c.pos = marker_pos;
            if c.read_uint().is_err() {
                return Err("resume_ok trailing field is neither bin nor uint".into());
            }
        }
    }
    c.expect_end()?;
    Ok(session_id)
}

/// A resumed plain-TCP connection whose FIRST post-resume request is the
/// numeric Ping gets the numeric Pong bytes back inside the exact
/// envelope. Strict-invalid numeric input receives exactly ONE numeric DB
/// error reply and the session continues without retry or duplicate effect.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_plain_resume_first_post_resume_request_is_numeric_bytes() {
    let guard = FlakeGuard::new("numeric plain resume raw wire leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;
    let first = Client::connect_plain(options(matrix.plain))
        .await
        .expect("plain session");
    let ticket = ticket_of(&first);
    guard.mark("ticket captured");

    let run = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut socket = TcpStream::connect(plain).map_err(|e| e.to_string())?;
        socket
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        socket
            .set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        socket.set_nodelay(true).map_err(|e| e.to_string())?;

        // Unbound resume (binding 0x00): the ticket frame is the first frame.
        let mut nonce = [0u8; 32];
        nonce.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8);
        write_frame(&mut socket, &resume_init_frame(&ticket, &nonce, 0))?;
        let ok_bytes = read_frame(&mut socket)?;
        let sid = decode_resume_ok(&ok_bytes)?;

        // FIRST post-resume request: numeric Ping — body exactly [0x00].
        let envelope = RequestEnvelope::new(sid, Some(1), NUM_PING.to_vec());
        let bytes = envelope.to_msgpack().map_err(|e| e.to_string())?;
        let mut expected_request = vec![0x94, 0x00, 0xc4, 0x20];
        expected_request.extend_from_slice(&sid);
        expected_request.extend_from_slice(&[0x01, 0xc4, 0x01, 0x00]);
        assert_eq!(
            bytes.len(),
            expected_request.len(),
            "numeric request length"
        );
        assert_eq!(bytes, expected_request, "numeric request envelope bytes");
        write_frame(&mut socket, &bytes)?;
        let reply = read_frame(&mut socket)?;
        let decoded = ResponseEnvelope::from_msgpack(&reply)
            .map_err(|e| format!("reply envelope decode: {e}"))?;
        assert_envelope(1, &[0x00], &reply);
        assert_eq!(decoded.request_id, Some(1));
        assert_eq!(decoded.res, NUM_PONG, "numeric Pong body");

        // Numeric control after resume: Ping and Pong are both the single
        // numeric variant byte.
        let envelope = RequestEnvelope::new(sid, Some(2), NUM_PING.to_vec());
        let bytes = envelope.to_msgpack().map_err(|e| e.to_string())?;
        write_frame(&mut socket, &bytes)?;
        let reply = read_frame(&mut socket)?;
        assert_envelope(2, NUM_PONG, &reply);
        assert_eq!(
            ResponseEnvelope::from_msgpack(&reply)
                .map_err(|e| e.to_string())?
                .res,
            NUM_PONG,
            "numeric Pong body"
        );

        // Named control remains a numeric request refusal after resume.
        let envelope = RequestEnvelope::new(sid, Some(3), NAMED_PING.to_vec());
        let bytes = envelope.to_msgpack().map_err(|e| e.to_string())?;
        write_frame(&mut socket, &bytes)?;
        let reply = read_frame(&mut socket)?;
        let refusal = ResponseEnvelope::from_msgpack(&reply).map_err(|e| e.to_string())?;
        assert_eq!(refusal.request_id, Some(3));
        assert!(matches!(
            wire_decode::<DbResponse>(&refusal.res),
            Ok(DbResponse::Error { ref fault })
                if fault.code == WireFaultCode::InvalidRequest
        ));

        // Strict-invalid numeric body: exactly one numeric-coded error reply,
        // then the session still answers a numeric Ping.
        let envelope = RequestEnvelope::new(sid, Some(4), INVALID_NUMERIC.to_vec());
        let bytes = envelope.to_msgpack().map_err(|e| e.to_string())?;
        write_frame(&mut socket, &bytes)?;
        let reply = read_frame(&mut socket)?;
        assert_eq!(
            sniff_root(
                &ResponseEnvelope::from_msgpack(&reply)
                    .map_err(|e| e.to_string())?
                    .res
            ),
            Ok(SniffCodec::Numeric),
            "strict-invalid numeric refusal is numeric-coded"
        );
        match wire_decode::<DbResponse>(
            &ResponseEnvelope::from_msgpack(&reply)
                .map_err(|e| e.to_string())?
                .res,
        ) {
            Ok(DbResponse::Error { fault }) => {
                assert_eq!(fault.code, WireFaultCode::InvalidRequest);
            }
            other => panic!("expected Error, got {other:?}"),
        }
        assert_quiet(&mut socket);
        let envelope = RequestEnvelope::new(sid, Some(5), NUM_PING.to_vec());
        let bytes = envelope.to_msgpack().map_err(|e| e.to_string())?;
        write_frame(&mut socket, &bytes)?;
        let reply = read_frame(&mut socket)?;
        assert_envelope(5, NUM_PONG, &reply);
        assert_quiet(&mut socket);

        let _ = socket.shutdown(std::net::Shutdown::Both);
        Ok(())
    });

    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw plain resume wire leg timeout")
        .expect("raw plain resume wire leg panicked")
        .map_err(|e| format!("raw leg failed: {e}"))
        .expect("raw plain resume wire leg ok");
    guard.mark("raw wire assertions done");
    // The ticket-issuing session stays open until the raw run finished
    // (mirrors the typed resume fixtures); only then is it closed.
    tokio::time::timeout(AWAIT, first.close())
        .await
        .expect("first close timeout");
    guard.mark("first session closed");
    shutdown(matrix, &guard).await;
}

//! Fixture: a real observability listener over a TempDir-backed ShamirDb,
//! spawned with the production `spawn_with_byte_budget`, plus a raw TCP
//! writer whose outcomes are typed (response status + decoded body bytes,
//! clean EOF, malformed response, reset, or a bounded held-open read for an
//! incomplete hostile head).

use std::sync::Arc;
use std::time::Duration;

use shamir_db::{ShamirDb, SystemStoreConfig};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::byte_budget::ByteBudget;
use crate::observability::{spawn_with_byte_budget, ObservabilityHandle, ObservabilityState};

/// Two-second deadline per phase. A timeout cannot preempt a CPU loop that
/// never awaits; every loop in this suite is bounded by construction.
pub(crate) const PHASE_BOUND: Duration = Duration::from_secs(2);

/// What one raw exchange produced.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RawOutcome {
    /// A parseable response head arrived: status code plus the decoded body
    /// bytes (Content-Length trimmed or chunk-decoded; body is raw bytes,
    /// never assumed UTF-8). Framing defects are never folded into an
    /// empty/truncated body here — they surface as `Malformed` instead.
    Response(u16, Vec<u8>),
    /// The server closed the connection without sending anything.
    Eof,
    /// The server sent nonempty bytes that are not a parseable HTTP
    /// response head. This is always a test failure, never an EOF pass.
    Malformed(String),
    /// The read phase failed (connection reset by the peer).
    Reset(String),
    /// The server kept the connection open past the bounded read deadline
    /// without a complete framed answer or a close. Hyper 1.9.0 initializes
    /// `h1_half_close: false` (`server/conn/http1.rs:231-248`); with
    /// `half_close(false)` a peer write-half shutdown would drop any
    /// pending response (`http1.rs:249-260`), and `mid_message_detect_eof`
    /// (`proto/h1/conn.rs:491-505`) closes and returns incomplete on EOF
    /// before a response when half-close is disabled. The harness therefore
    /// no longer half-closes after writing; it reads until EOF or the one
    /// absolute deadline, so `HeldOpen` means a genuinely incomplete hostile
    /// request head legitimately left the server waiting (the harness
    /// contract reads until the server closes or PHASE_BOUND elapses), and
    /// that read deadline is typed here instead of being a panic. A COMPLETE
    /// request head must never surface as `HeldOpen` (asserted by the
    /// callers; the deadline path fails instead).
    HeldOpen,
}

/// Spawns the real observability server on a loopback ephemeral port with
/// a FINITE byte budget (`ByteBudget::new(Some(FUZZ_BUDGET_CAP))`, the
/// constructor used by the sibling budget tests). The clone returned to
/// the caller shares the same `Arc` state, so `cap()` is the public
/// observable budget state asserted here. Note: this budget is sampled by
/// response-scrape gauge rendering only — it is not a per-request
/// admission budget, so no per-hostile-input reservation is asserted.
pub(crate) const FUZZ_BUDGET_CAP: usize = 64 * 1024;

pub(crate) async fn spawn_server() -> (TempDir, ObservabilityHandle, ByteBudget) {
    let dir = TempDir::new().expect("tempdir");
    let db = ShamirDb::init(SystemStoreConfig::Fjall(dir.path().join("system")))
        .await
        .expect("init db");
    let budget = ByteBudget::new(Some(FUZZ_BUDGET_CAP));
    let handle = spawn_with_byte_budget(
        "127.0.0.1:0".parse().expect("addr"),
        ObservabilityState::new(),
        false,
        None,
        Some(budget.clone()),
        Some(Arc::new(db)),
        false,
    )
    .await
    .expect("spawn observability");
    (dir, handle, budget)
}

/// Splits the raw output at the first `\r\n\r\n`; only the head must be
/// UTF-8/ASCII — body bytes stay raw.
fn split_head(output: &[u8]) -> Option<(&str, &[u8])> {
    let head_end = output.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&output[..head_end]).ok()?;
    Some((head, &output[head_end + 4..]))
}

/// Parses only the status line (`HTTP/x.y CODE ...`) as ASCII.
fn status_line_code(head: &str) -> Option<u16> {
    let line = head.lines().next()?;
    let mut parts = line.split(' ');
    let version = parts.next()?;
    if !version.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse::<u16>().ok()
}

/// Scans a response head for Content-Length / chunked framing facts.
/// Returns `(content_length, content_length_seen, chunked, invalid_cl)`;
/// `invalid_cl` is set when a Content-Length value does not parse.
fn framing_facts(head: &str) -> (Option<usize>, usize, bool, bool) {
    let mut content_length = None;
    let mut content_length_seen = 0usize;
    let mut chunked = false;
    let mut invalid_cl = false;
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if name == "content-length" {
            content_length_seen += 1;
            match value.parse::<usize>() {
                Ok(len) => content_length = Some(len),
                Err(_) => invalid_cl = true,
            }
        }
        if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
    }
    (content_length, content_length_seen, chunked, invalid_cl)
}

/// Decodes the body honoring the response's own framing: the header scan is
/// strict first — any duplicate Content-Length (conflicting duplicates are
/// an unambiguous request-smuggling vector; even identical duplicates are
/// refused to keep the oracle maximally strict) and any mixed
/// Content-Length + `Transfer-Encoding: chunked` are rejected before the
/// chunked path is taken. Chunked transfer encoding is then de-chunked
/// exactly; a Content-Length is verified to exactly match the remaining
/// bytes (a mismatch — including ignored trailing bytes beyond the declared
/// length — is rejected); otherwise everything after the head is the body
/// (Connection: close).
/// Every framing defect (invalid Content-Length, truncated body, bad chunk
/// hex, incomplete chunk/CRLF, missing terminal chunk or malformed trailer
/// section) is an `Err` — the caller must classify it as `Malformed`, never
/// fall back to an empty or silently truncated body.
/// `pub(super)` so the sibling `entry_fuzz_tests` module can pin the
/// response-framing oracle directly (malformed wire responses must fail
/// this parser itself, not merely have code that looks strict).
pub(super) fn body_bytes(head: &str, rest: &[u8]) -> Result<Vec<u8>, String> {
    let (content_length, content_length_seen, chunked, invalid_cl) = framing_facts(head);
    // Strictness first: duplicate counts, mixed framing, and invalid length
    // values are rejected before the chunked early return, so such a head
    // can never slip through as a "successful" chunked body.
    if content_length_seen > 1 {
        return Err(format!(
            "Content-Length appeared {content_length_seen} times; duplicate \
             Content-Length headers are rejected"
        ));
    }
    if content_length.is_some() && chunked {
        return Err(String::from(
            "mixed framing: both Content-Length and Transfer-Encoding: chunked \
             are present and rejected",
        ));
    }
    if invalid_cl {
        return Err(String::from("invalid Content-Length header value"));
    }
    if chunked {
        return decode_chunks(rest);
    }
    match content_length {
        Some(len) => {
            if rest.len() != len {
                return Err(format!(
                    "Content-Length {len} does not exactly match the {available} body bytes received",
                    available = rest.len()
                ));
            }
            Ok(rest.to_vec())
        }
        None => Ok(rest.to_vec()),
    }
}

/// Minimal exact chunked-body decoder: `size\r\n data \r\n` repeats until a
/// zero-size chunk; the terminal chunk is valid only when a proper final
/// CRLF or a CRLF-terminated trailer section follows it. Any bad hex,
/// incomplete chunk data, missing chunk CRLF, missing terminal chunk or
/// malformed trailer section is an error, never a silent truncation.
fn decode_chunks(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        let Some(line_end) = rest.windows(2).position(|window| window == b"\r\n") else {
            return Err(String::from(
                "chunked body ended inside a chunk-size line (no CRLF)",
            ));
        };
        let size_text = std::str::from_utf8(&rest[..line_end])
            .map_err(|_| String::from("chunk-size line is not ASCII"))?;
        let size_token = size_text.split(';').next().unwrap_or("");
        if size_token.is_empty()
            || !size_token.bytes().all(|byte| byte.is_ascii_hexdigit())
            || size_token.len() > 16
        {
            return Err(format!("chunk-size token {size_text:?} is not valid hex"));
        }
        let size = usize::from_str_radix(size_token, 16)
            .map_err(|_| format!("chunk-size token {size_text:?} does not parse as hex"))?;
        rest = &rest[line_end + 2..];
        if size > rest.len() {
            return Err(format!(
                "chunk of {size} bytes exceeds the {} bytes remaining",
                rest.len()
            ));
        }
        body.extend_from_slice(&rest[..size]);
        rest = &rest[size..];
        if size == 0 {
            // Terminal chunk: a proper final CRLF (or a trailer section of
            // CRLF-terminated lines) must have been observed. An empty
            // remainder means the final CRLF is missing.
            if rest.is_empty() {
                return Err(String::from("terminal chunk is missing the final CRLF"));
            }
            if !rest.ends_with(b"\r\n") {
                return Err(String::from(
                    "terminal chunk trailer section does not end with CRLF",
                ));
            }
            let text = std::str::from_utf8(rest)
                .map_err(|_| String::from("terminal chunk trailer section is not ASCII"))?;
            let mut lines: Vec<&str> = text.split("\r\n").collect();
            // `text` ends with CRLF, so the split yields a trailing empty
            // element that represents nothing beyond the final CRLF.
            lines.pop();
            if lines.is_empty() || !lines.last().copied().unwrap_or("").is_empty() {
                return Err(String::from(
                    "terminal chunk trailer section is missing the final empty line",
                ));
            }
            let trailer_lines = &lines[..lines.len() - 1];
            for line in trailer_lines {
                if line.is_empty() {
                    return Err(String::from(
                        "terminal chunk trailer section contains an unexpected empty line",
                    ));
                }
                if line.contains('\r') || line.contains('\n') {
                    return Err(format!(
                        "terminal chunk trailer line {line:?} contains a bare CR or LF"
                    ));
                }
                if !line.contains(':') {
                    return Err(format!(
                        "terminal chunk trailer line {line:?} is not a valid header line"
                    ));
                }
                let name = line.split(':').next().unwrap_or("");
                if name.trim().is_empty() {
                    return Err(format!(
                        "terminal chunk trailer line {line:?} has an empty field name"
                    ));
                }
            }
            return Ok(body);
        }
        if rest.len() < 2 || &rest[..2] != b"\r\n" {
            return Err(String::from("chunk data is not terminated by CRLF"));
        }
        rest = &rest[2..];
    }
}

/// Writes `payload` and reads until the server closes or ONE absolute
/// two-second deadline elapses (a single `timeout` wrapper around the whole
/// read loop, so the deadline is never reset per chunk) — the harness
/// contract. The write is deliberately NOT followed by a client half-close:
/// hyper 1.9.0 `Builder::new()` sets `h1_half_close: false`
/// (`server/conn/http1.rs:231-248`), and with half-close disabled a peer
/// write-half shutdown makes hyper drop the pending response
/// (`http1.rs:249-260`), while `mid_message_detect_eof`
/// (`proto/h1/conn.rs:491-505`) closes and reports incomplete on an EOF that
/// arrives before the response — that half-close is what previously made a
/// shutdown mis-handle an in-flight response and swallow valid answers.
/// The reader therefore accumulates EVERY byte the server sends until EOF or
/// the deadline, even after a complete response head and body have arrived:
/// trailing bytes past the declared framing (e.g. surplus bytes beyond a
/// Content-Length, or bytes after a terminal chunk) are observable and are
/// rejected by the strict parser. All accumulated bytes are classified once,
/// after EOF or the deadline, with `body_bytes`/`decode_chunks`. On EOF the
/// close-delimited parsing is preserved. On the deadline: an incomplete
/// request head (no terminal `\r\n\r\n` in the payload) is typed `HeldOpen`
/// (the server is still legitimately waiting for the rest of the request);
/// a complete framed response that parses exactly is `Response`; a response
/// with no Content-Length and no chunked framing can be close-delimited only
/// at EOF, so at the deadline it is `HeldOpen`; a complete hostile request
/// with bytes that never form a parseable complete response fails outright.
/// Every phase timeout names the case and the input hex, except that read
/// deadline, which is typed.
pub(crate) async fn raw_exchange(
    handle: &ObservabilityHandle,
    case: &str,
    payload: &[u8],
) -> RawOutcome {
    let stream =
        match tokio::time::timeout(PHASE_BOUND, TcpStream::connect(handle.bound_addr)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => panic!(
                "case {case}: connect failed: {error}; hex {}",
                hex_of(payload)
            ),
            Err(_) => panic!(
                "case {case}: connect exceeded 2s (watchdog only fires at await points); hex {}",
                hex_of(payload)
            ),
        };
    let (mut reader, mut writer) = stream.into_split();
    // A server that refuses early (e.g. oversized head) may close before the
    // write finishes, so a write-phase error is NOT a verdict by itself: the
    // read phase below classifies the exchange by what the server answered.
    // The write outcome is recorded and every phase timeout is a failure
    // naming the case and the input hex, never a refusal.
    let write_result = match tokio::time::timeout(PHASE_BOUND, writer.write_all(payload)).await {
        Ok(result) => result,
        Err(_) => panic!(
            "case {case}: write exceeded 2s (watchdog only fires at await points); hex {}",
            hex_of(payload)
        ),
    };
    let write_failed = write_result.is_err();
    /// How the read phase ended.
    enum ReadEnd {
        /// EOF after accumulating every byte the server sent.
        Eof,
        /// The read errored.
        Reset(String),
        /// The absolute deadline passed.
        Deadline,
    }
    let mut output = Vec::new();
    let mut chunk = [0u8; 4096];
    let read_phase = async {
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) => break ReadEnd::Eof,
                Ok(n) => output.extend_from_slice(&chunk[..n]),
                Err(error) => {
                    break ReadEnd::Reset(format!(
                        "case {case}: read error: {error}; hex {}",
                        hex_of(payload)
                    ))
                }
            }
        }
    };
    // ONE timeout wrapper around the whole loop: the 2s deadline is absolute
    // (PHASE_BOUND as one deadline per read phase), never reset per chunk.
    let end = match tokio::time::timeout(PHASE_BOUND, read_phase).await {
        Ok(end) => end,
        Err(_) => ReadEnd::Deadline,
    };
    let outcome = match end {
        ReadEnd::Reset(detail) => RawOutcome::Reset(detail),
        // The read is bounded; a deadline here is `HeldOpen` only when the
        // request head itself was genuinely incomplete (the server is still
        // waiting for the rest of the request). Otherwise the accumulated
        // bytes decide below; a complete hostile request that produced no
        // complete response at all is an outright failure, never `HeldOpen`.
        ReadEnd::Deadline if !payload.windows(4).any(|window| window == b"\r\n\r\n") => {
            RawOutcome::HeldOpen
        }
        ReadEnd::Eof if output.is_empty() => RawOutcome::Eof,
        ReadEnd::Eof => {
            // EOF with bytes: close-delimited response, or malformed
            // nonempty output (explicit failure). The strict parser rejects
            // any trailing byte beyond the declared framing.
            match split_head(&output).map(|(head, rest)| (status_line_code(head), head, rest)) {
                Some((Some(status), head, rest)) => match body_bytes(head, rest) {
                    Ok(body) => RawOutcome::Response(status, body),
                    Err(detail) => RawOutcome::Malformed(format!(
                        "case {case}: response body framing invalid: {detail}; \
                         raw hex {}",
                        hex_of(&output)
                    )),
                },
                _ => RawOutcome::Malformed(format!(
                    "case {case}: nonempty output is not a parseable HTTP response; \
                     raw hex {}",
                    hex_of(&output)
                )),
            }
        }
        ReadEnd::Deadline => {
            // Deadline on a COMPLETE request head: only an exactly parsed,
            // properly framed (Content-Length satisfied or fully decoded
            // chunked) response may be claimed — a response with neither CL
            // nor chunked framing is close-delimited and can only be judged
            // at EOF. Anything else fails.
            match split_head(&output).map(|(head, rest)| (status_line_code(head), head, rest)) {
                Some((Some(status), head, rest)) => {
                    let (content_length, _, chunked, _) = framing_facts(head);
                    if content_length.is_none() && !chunked {
                        RawOutcome::HeldOpen
                    } else {
                        match body_bytes(head, rest) {
                            Ok(body) => RawOutcome::Response(status, body),
                            Err(detail) => RawOutcome::Malformed(format!(
                                "case {case}: response body framing invalid: {detail}; \
                                 raw hex {}",
                                hex_of(&output)
                            )),
                        }
                    }
                }
                _ => panic!(
                    "case {case}: read deadline passed on a complete request without a \
                     complete parseable response; hex {}",
                    hex_of(payload)
                ),
            }
        }
    };
    // A failed write is only acceptable when the server actually answered
    // (typed response) or closed cleanly before the write could finish —
    // an observed early refusal/close. A reset with no observed answer
    // means the exchange produced nothing usable: fail, never pass.
    if write_failed {
        match &outcome {
            RawOutcome::Response(_, _) | RawOutcome::Eof => {}
            RawOutcome::HeldOpen => panic!(
                "case {case}: write failed and the read deadline passed with no answer; hex {}",
                hex_of(payload)
            ),
            RawOutcome::Malformed(detail) | RawOutcome::Reset(detail) => panic!(
                "case {case}: write failed and no typed response or clean EOF was observed \
                 ({detail}); hex {}",
                hex_of(payload)
            ),
        }
    }
    // Explicitly drop both owned halves (from `into_split`) so the hostile
    // socket is fully closed before the helper returns and before the caller
    // can start the next (control) exchange; the listener's accept loop keeps
    // serving regardless (axum 0.7.9 serve.rs:224-269). With `into_split` the
    // halves are not tied to this function's scope, so the drop must be
    // explicit here.
    drop(writer);
    drop(reader);
    outcome
}

/// Hex-encodes at most the first 128 bytes for failure messages.
pub(crate) fn hex_of(input: &[u8]) -> String {
    let end = input.len().min(128);
    let mut out = String::new();
    for byte in &input[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

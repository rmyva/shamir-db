//! Observability-entrance hostile-input properties: raw untrusted bytes on
//! the wire end in a typed response status or a clean connection close, the
//! listener never panics, and the documented `/healthz` contract keeps
//! working after every refusal (same instance, same listener).
//!
//! DISCLOSED LIMITATION — the `ByteBudget` here is NOT a per-request
//! admission budget. In this service it is consumed only by the response
//! scrape rendering (`observability/mod.rs:708-768`: the metrics handler
//! samples it into the `shamir_response_budget_waiters` gauge); no hostile
//! INPUT reserves bytes from it, and this service has no body-admission
//! path that would. There is therefore no observable per-refusal budget
//! delta to assert, and the per-hostile-input zero-used assertions were
//! removed as vacuous. What IS asserted: the listener spawns with a FINITE
//! budget (cap unchanged) and every exchange stays typed without panic.

use super::prng::Xorshift;
use super::support::{body_bytes, raw_exchange, spawn_server, RawOutcome, FUZZ_BUDGET_CAP};
use crate::byte_budget::ByteBudget;
use crate::observability::ObservabilityHandle;

/// Concurrent connections per group in the exhaustive mutation sweep.
const CASE_CONCURRENCY: usize = 16;

/// Typed control request model. STATEMENT ON PRODUCERS: no typed HTTP
/// request serializer exists anywhere in this crate (the observability
/// service only ever ANSWERS HTTP; it never composes client requests), and
/// the sibling production writer in `handle_tests.rs` is private to its own
/// module path, so no crate producer is reusable here. This local model is
/// therefore the suite's own service-specific control: it composes the
/// request from typed fields with explicit CRLF line endings using the
/// standard HTTP/1.1 writer grammar, and it shares no code with the test
/// parser in `support.rs`, so the control stays independent from the
/// response-parsing implementation it exercises.
struct HealthRequest {
    method: &'static str,
    target: &'static str,
    host: &'static str,
    connection: &'static str,
}

impl HealthRequest {
    /// Encodes the request-line plus standard fields with explicit CRLF
    /// terminators and the mandatory empty-line end of head.
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(self.method.as_bytes());
        out.push(b' ');
        out.extend_from_slice(self.target.as_bytes());
        out.extend_from_slice(b" HTTP/1.1\r\n");
        out.extend_from_slice(b"Host: ");
        out.extend_from_slice(self.host.as_bytes());
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(b"Connection: ");
        out.extend_from_slice(self.connection.as_bytes());
        out.extend_from_slice(b"\r\n\r\n");
        out
    }
}

/// Builds the `/healthz` control request bytes from the typed model.
fn healthz_control() -> Vec<u8> {
    HealthRequest {
        method: "GET",
        target: "/healthz",
        host: "shamir.test",
        connection: "close",
    }
    .encode()
}

/// Fails with case name and truncated hex input.
fn fail(case: &str, input: &[u8], detail: &str) -> String {
    let end = input.len().min(128);
    let mut hex = String::new();
    for byte in &input[..end] {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("case {case}: {detail}; hex {hex}")
}

/// Asserts the typed outcome classes: a documented response status or a
/// clean close; then asserts the budget stays configured (finite cap) and
/// re-checks the healthz control on the same listener instance. The
/// budget's `used()` count is deliberately NOT asserted here: hostile
/// request bytes never reserve from it (see module doc — it is sampled
/// only by response-scrape gauge rendering).
async fn assert_typed(
    handle: &ObservabilityHandle,
    budget: &ByteBudget,
    case: &str,
    payload: &[u8],
) {
    let outcome = raw_exchange(handle, case, payload).await;
    match outcome {
        RawOutcome::Response(status, body) => {
            // Only a documented refusal status or the route's known 200
            // control body (`ok\n`) is acceptable. No arbitrary 2xx passes:
            // a 2xx with any other body (e.g. an unexpected route answer)
            // is a finding, and any 5xx (e.g. a panic mapped to 500) is a
            // finding, not a pass.
            let documented = matches!(status, 400 | 404 | 405 | 408 | 413 | 414 | 431 | 501)
                || (status == 200 && body.as_slice() == b"ok\n");
            assert!(
                documented,
                "{}",
                fail(
                    case,
                    payload,
                    &format!(
                        "status {status} with body {:?} is neither a documented refusal \
                         nor 200 with body b\"ok\\n\"",
                        String::from_utf8_lossy(&body)
                    )
                )
            );
        }
        RawOutcome::Eof => {}
        // A hostile complete input may legitimately be answered with a typed
        // refusal response OR met with a clean close/reset; a reset is
        // accepted here because this helper is only ever called on hostile
        // input (the valid seed control uses its own strict
        // `assert_healthz_ok` instead).
        RawOutcome::Reset(_) => {}
        RawOutcome::HeldOpen => {
            // Legal only for a genuinely incomplete hostile head: the server
            // is still waiting for the rest of the request (hyper 1.9.0
            // `h1_half_close: false`, `server/conn/http1.rs:231-248`, so the
            // harness no longer half-closes; see `support.rs`). A payload
            // containing a complete head (terminal `\r\n\r\n`) must never be
            // held open — that would mean a valid request passed as EOF-class.
            assert!(
                !payload.windows(4).any(|window| window == b"\r\n\r\n"),
                "{}",
                fail(
                    case,
                    payload,
                    "complete request head was held open past the read deadline"
                )
            );
        }
        RawOutcome::Malformed(detail) => panic!(
            "{}",
            fail(
                case,
                payload,
                &format!("malformed nonempty response: {detail}")
            )
        ),
    }
    // Budget state is response-scrape gauge state, not admission state:
    // only the finite, unchanged cap is observable per hostile input.
    assert_eq!(
        budget.cap(),
        Some(FUZZ_BUDGET_CAP),
        "budget cap must stay configured"
    );
    let control = raw_exchange(handle, "healthz_control_after_refusal", &healthz_control()).await;
    assert_healthz_ok(
        &control,
        case,
        payload,
        "healthz control broke after the refusal",
    );
}

/// Exact `/healthz` body contract: the documented producer `healthz()` in
/// `observability/mod.rs` returns `"ok\n"`; the decoded body bytes must be
/// exactly that, and the status exactly 200.
fn assert_healthz_ok(outcome: &RawOutcome, case: &str, payload: &[u8], detail: &str) {
    match outcome {
        RawOutcome::Response(200, body) => {
            assert_eq!(
                body,
                b"ok\n".as_slice(),
                "{}",
                fail(
                    case,
                    payload,
                    &format!(
                        "{detail}: body {:?} != b\"ok\\n\"",
                        String::from_utf8_lossy(body)
                    )
                )
            );
        }
        other => panic!(
            "{}",
            fail(
                case,
                payload,
                &format!("{detail}: got {other:?}, expected 200 with body b\"ok\\n\"")
            )
        ),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_seed_control_returns_200_healthz() {
    let (_dir, handle, budget) = spawn_server().await;
    let outcome = raw_exchange(&handle, "seed_control", &healthz_control()).await;
    assert_healthz_ok(
        &outcome,
        "seed_control",
        &healthz_control(),
        "accepted seed control",
    );
    assert_eq!(budget.cap(), Some(FUZZ_BUDGET_CAP));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_connection_is_a_clean_close() {
    let (_dir, handle, _budget) = spawn_server().await;
    let outcome = raw_exchange(&handle, "empty_connection", b"").await;
    assert!(
        matches!(
            outcome,
            RawOutcome::Eof | RawOutcome::HeldOpen | RawOutcome::Response(400, _)
        ),
        "empty connection must close cleanly, stay bounded held-open, or answer 400"
    );
    let control = raw_exchange(&handle, "healthz_control_after_empty", &healthz_control()).await;
    assert_healthz_ok(
        &control,
        "healthz_control_after_empty",
        b"",
        "healthz control broke after the empty connection",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mutated_healthz_requests_stay_typed() {
    let (_dir, handle, budget) = spawn_server().await;
    let seed = healthz_control();
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    // EVERY single-byte position of the small seed.
    for byte in REPLACEMENTS {
        for (offset, slot) in seed.iter().enumerate() {
            if *slot == byte {
                continue; // no-op flip: the seed byte already matches
            }
            let mut payload = seed.clone();
            payload[offset] = byte;
            cases.push((format!("replace_{byte:02x}_{offset}"), payload));
        }
    }
    // EVERY proper prefix of the seed.
    for len in 1..seed.len() {
        cases.push((format!("prefix_{len}"), seed[..len].to_vec()));
    }
    cases.push((String::from("http09"), b"GET /healthz\r\n\r\n".to_vec()));
    cases.push((
        String::from("unknown_route"),
        b"GET /nope HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".to_vec(),
    ));
    // Every incomplete head is held open until the 2 s read deadline, so the
    // cases run in concurrent groups of `CASE_CONCURRENCY` (independent
    // connections to one listener) instead of one deadline after another.
    for group in cases.chunks(CASE_CONCURRENCY) {
        futures_util::future::join_all(
            group
                .iter()
                .map(|(case, payload)| assert_typed(&handle, &budget, case, payload)),
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_bytes_never_panic_and_stay_typed() {
    let (_dir, handle, budget) = spawn_server().await;
    let mut prng = Xorshift::new(0x2188_5eed_1337_u64);
    for index in 0..8 {
        let len = 16 + prng.below(240);
        let payload: Vec<u8> = (0..len).map(|_| (prng.next_u64() & 0xff) as u8).collect();
        assert_typed(&handle, &budget, &format!("random_{index}"), &payload).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_request_line_and_header_flood_stay_typed() {
    let (_dir, handle, budget) = spawn_server().await;
    let mut huge = Vec::from(&b"GET /"[..]);
    huge.extend(std::iter::repeat_n(b'a', 64 * 1024));
    huge.extend_from_slice(b" HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_typed(&handle, &budget, "huge_request_line", &huge).await;

    let mut flood = Vec::from(&b"GET /healthz HTTP/1.1\r\nHost: x\r\n"[..]);
    for index in 0..200 {
        flood.extend_from_slice(format!("X-Fuzz-{index}: v\r\n").as_bytes());
    }
    flood.extend_from_slice(b"Connection: close\r\n\r\n");
    assert_typed(&handle, &budget, "header_flood", &flood).await;
}

/// Direct oracle pinning: the response-framing decoder itself (not just
/// code that looks strict) must reject malformed wire responses and accept
/// exactly valid chunked terminations, including one valid trailer line.
/// Deliberately offline: no server, no socket — the parser oracle is
/// exercised directly on head/rest slices.
#[test]
fn response_framing_oracle_rejects_malformed_and_accepts_valid_termination() {
    let cl_head = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n";
    // Content-Length 2 with three trailing body bytes must be rejected.
    assert!(
        body_bytes(cl_head, b"okx").is_err(),
        "CL: 2 with trailing bytes must fail the oracle"
    );
    // Body of exactly 2 bytes is accepted under the same head.
    assert_eq!(body_bytes(cl_head, b"ok").ok(), Some(b"ok".to_vec()));

    let chunk_head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    // Truncated terminal chunk: no final CRLF at all.
    assert!(
        body_bytes(chunk_head, b"0\r\n").is_err(),
        "terminal chunk without final CRLF must fail the oracle"
    );
    // Exact valid empty-chunked termination.
    assert_eq!(body_bytes(chunk_head, b"0\r\n\r\n").ok(), Some(Vec::new()));
    // One valid trailer line after the terminal chunk is accepted.
    assert_eq!(
        body_bytes(chunk_head, b"0\r\nTrailer: x\r\n\r\n").ok(),
        Some(Vec::new())
    );
    // Conflicting duplicate Content-Length values must be rejected; this
    // oracle rejects ANY duplicate count, including identical values.
    for dup_head in [
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n",
    ] {
        assert!(
            body_bytes(dup_head, b"ok").is_err(),
            "duplicate Content-Length headers in {dup_head:?} must fail the oracle"
        );
    }
    // Mixed Content-Length + Transfer-Encoding framing is rejected outright.
    let mixed_head = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n";
    assert!(
        body_bytes(mixed_head, b"ok").is_err(),
        "mixed Content-Length + chunked framing must fail the oracle"
    );
    // An empty trailer field name after the terminal chunk must be rejected.
    assert!(
        body_bytes(chunk_head, b"0\r\n: v\r\n\r\n").is_err(),
        "empty trailer field name must fail the oracle"
    );
    // Malformed trailer lines must fail: no colon, an embedded empty
    // line, and a bare CR each individually reject.
    for bad in [
        b"0\r\nnot-a-header\r\n\r\n".as_slice(),
        b"0\r\n\r\n\r\n",
        b"0\r\na\rb\r\n\r\n",
    ] {
        assert!(
            body_bytes(chunk_head, bad).is_err(),
            "malformed trailer section {bad:?} must fail the oracle"
        );
    }
}

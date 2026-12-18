//! Token-WebSocket numeric loop depth-gate boundaries: numeric bodies at
//! 256 containers are accepted, 257 refused before recursion, then control works.

use super::*;
use shamir_query_types::wire::codec::wire_encode;

fn numeric_spliced_execute_request(depth: usize) -> Vec<u8> {
    let mut batch = Batch::new();
    batch
        .try_query(
            "t",
            Query::from("t").where_eq(
                "f",
                shamir_query_types::filter::FilterValue::Array(vec![
                    shamir_query_types::filter::FilterValue::Null,
                ]),
            ),
        )
        .expect("hostile query builds");
    let request = batch.try_build().expect("build typed batch");
    let shallow = wire_encode(&DbRequest::Execute {
        query_version: 0,
        db: "main".to_owned(),
        batch: request,
    })
    .expect("encode shallow numeric DbRequest::Execute");
    splice_numeric_filter_value(shallow, depth)
}

/// Numeric filter values nest as `{6: [..]}` (two containers per array
/// level) and end in `0` (Null, no container) or `{1: true}` (one
/// container); `extra` is the number of containers added over the bare Null
/// leaf, so any physical depth is reachable.
fn splice_numeric_filter_value(shallow: Vec<u8>, extra: usize) -> Vec<u8> {
    let needle = [0x81_u8, 0x06_u8, 0x91_u8, 0x00_u8]; // {Array: [Null]}
    let hits: Vec<usize> = shallow
        .windows(4)
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(offset, _)| offset)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "numeric producer body must contain one filter array leaf"
    );
    let at = hits[0];
    let mut out = Vec::with_capacity(shallow.len() + 3 * (extra / 2) + 3);
    out.extend_from_slice(&shallow[..at]);
    for _ in 0..extra / 2 {
        out.extend_from_slice(&[0x81, 0x06, 0x91]);
    }
    if extra % 2 == 1 {
        out.extend_from_slice(&[0x81, 0x01, 0xc3]); // {Bool: true} leaf
    } else {
        out.push(0x00); // Null leaf
    }
    out.extend_from_slice(&shallow[at + 4..]);
    out
}

fn numeric_cap_boundary_fixtures() -> (Vec<u8>, Vec<u8>) {
    const PROBE_LEVELS: usize = 16;
    let probe = numeric_spliced_execute_request(PROBE_LEVELS);
    let overhead = shamir_connect::common::msgpack_extent::max_container_depth(&probe)
        .expect("numeric producer probe fixture must scan")
        - PROBE_LEVELS;
    let cap = shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
    let at_cap = numeric_spliced_execute_request(cap - overhead);
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&at_cap),
        Some(cap),
        "numeric at-cap fixture must measure exactly 256 containers from the body root"
    );
    let above_cap = numeric_spliced_execute_request(cap - overhead + 1);
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&above_cap),
        Some(cap + 1),
        "numeric cap+1 fixture must measure exactly 257 containers from the body root"
    );
    (at_cap, above_cap)
}

fn cap_boundary_fixtures() -> (Vec<u8>, Vec<u8>) {
    numeric_cap_boundary_fixtures()
}

/// At-cap boundary at the real token-WebSocket entrance: the inner request is
/// exactly 256 containers deep; the outer transport envelope is not counted.
/// It must dispatch on the nominal production worker stack and reply exactly once.
/// `TokenMode::ReadWrite` with NO database allowlist (token_fixture.rs),
/// so scope classifies the read `Execute` as allowed and the fixture's
/// `PongHandler` answers `b"pong"` (token_loop_hostile_tests.rs:83-96) —
/// the reply must be a `SuccessReply` echoing rid Some(7) with res
/// `pong` and the handler executed EXACTLY once; never a
/// `request_depth_limit` gate refusal.
#[test]
fn inner_req_at_encoded_depth_cap_traverses_gate_on_nominal_stack() {
    let case = "inner req depth cap at".to_owned();
    let watchdog_case = case.clone();
    let (done, worker_finished) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::Builder::new()
        // Matches the nominal production Tokio worker stack (2 MiB): the
        // at-cap decode must be survivable where production runs it.
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("case runtime");
                runtime.block_on(async {
                    let fixture = TokenFixture::open().await;
                    let (req, _above) = cap_boundary_fixtures();
                    assert_eq!(
                        shamir_connect::common::msgpack_extent::max_container_depth(&req),
                        Some(256),
                        "numeric request body must be exactly 256 containers deep"
                    );
                    let frame = RequestEnvelope::new(fixture.sid, Some(7), req)
                        .to_msgpack()
                        .expect("encode outer envelope");
                    RequestEnvelopeView::from_msgpack(&frame)
                        .expect("outer envelope strictly valid");
                    let exec_before = fixture.executions();
                    let mut harness = open_loop(&fixture);
                    harness.feed(&case, frame).await;
                    match harness.wait_reply(&case).await {
                        Some(Reply::Success(success)) => {
                            assert_eq!(success.rid, Some(7), "{case}: trusted rid not preserved");
                            assert_eq!(
                                success.res.as_slice(),
                                b"pong".as_slice(),
                                "{case}: at-cap legal bytes must dispatch to the exact \
                                 fixture verdict (pong), got {:?}",
                                success.res
                            );
                        }
                        Some(other) => panic!(
                            "{case}: at-cap legal bytes must NOT be refused (no \
                             request_depth_limit), got {other:?}"
                        ),
                        None => panic!("{case}: no typed reply at cap"),
                    }
                    assert_eq!(
                        fixture.executions() - exec_before,
                        1,
                        "{case}: at-cap request must execute the handler exactly once"
                    );
                    let (numeric_at_cap, _numeric_above) = numeric_cap_boundary_fixtures();
                    assert_eq!(
                        shamir_connect::common::msgpack_extent::max_container_depth(
                            &numeric_at_cap
                        ),
                        Some(256),
                        "numeric request body must be exactly 256 containers deep"
                    );
                    let numeric_frame = RequestEnvelope::new(fixture.sid, Some(8), numeric_at_cap)
                        .to_msgpack()
                        .expect("encode numeric outer envelope");
                    harness.feed(&case, numeric_frame).await;
                    match harness.wait_reply(&case).await {
                        Some(Reply::Success(success)) => {
                            assert_eq!(success.rid, Some(8));
                            assert_eq!(success.res.as_slice(), b"pong");
                        }
                        other => panic!("{case}: numeric at-cap request must dispatch: {other:?}"),
                    }
                    assert_eq!(
                        fixture.executions() - exec_before,
                        2,
                        "{case}: numeric at-cap request must execute exactly once"
                    );
                    harness.assert_no_more_replies(&case);
                    // Shallow valid control on the SAME loop: still dispatches.
                    harness.feed(&case, ping_envelope(fixture.sid)).await;
                    let ctrl = harness.wait_reply(&case).await;
                    assert!(
                        is_success(ctrl.as_ref()),
                        "{case}: no control dispatch: {ctrl:?}"
                    );
                    harness.assert_no_more_replies(&case);
                    // The at-cap assertions above also check both codec bodies at 256.
                    harness.shutdown(&case).await;
                });
            }));
            if let Err(inner) = result {
                let message = inner
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| inner.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| String::from("non-string at-cap worker panic"));
                panic!("at-cap worker panicked: {message}");
            }
            done.send(())
                .expect("at-cap worker: completion handoff to the watchdog failed");
        })
        .expect("spawn at-cap worker");
    match worker_finished.recv_timeout(CASE_BUDGET) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "case {watchdog_case}: worker exceeded the {CASE_BUDGET:?} external watchdog \
             deadline; the worker thread cannot be forcibly cancelled and continues to run"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!(
            "case {watchdog_case}: worker thread dropped the completion channel without \
             sending (worker panicked before reporting)"
        ),
    }
    handle.join().expect("at-cap worker join");
}

/// Cap+1 boundary at the token-WebSocket entrance: the 257-container inner body
/// gets the typed request-depth reply and no handler dispatch.
/// The same loop dispatches a shallow Ping control after the refusal.
#[test]
fn inner_req_numeric_depth_cap_is_invalid_request_without_dispatch() {
    let case = "inner req depth cap".to_owned();
    with_watchdog(case.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            let fixture = TokenFixture::open().await;
            let (_at_cap, above_cap) = numeric_cap_boundary_fixtures();
            assert_eq!(
                shamir_connect::common::msgpack_extent::max_container_depth(&above_cap),
                Some(257),
                "numeric over-limit body must contain 257 physical containers"
            );
            let frame = RequestEnvelope::new(fixture.sid, Some(7), above_cap)
                .to_msgpack()
                .expect("encode outer envelope");
            RequestEnvelopeView::from_msgpack(&frame).expect("outer envelope strictly valid");
            let exec_before = fixture.executions();
            let mut harness = open_loop(&fixture);
            harness.feed(&case, frame).await;
            match harness.wait_reply(&case).await {
                Some(Reply::Error(ErrorMirror { rid, error })) => {
                    assert_eq!(rid, Some(7), "{case}: trusted rid preserved");
                    assert_eq!(error, "request_depth_limit");
                }
                other => panic!("{case}: numeric over-depth request not refused: {other:?}"),
            }
            harness.assert_no_more_replies(&case);
            assert_eq!(
                fixture.executions() - exec_before,
                0,
                "depth refusals must not dispatch"
            );
            let (_numeric_at, numeric_req) = numeric_cap_boundary_fixtures();
            assert_eq!(
                shamir_connect::common::msgpack_extent::max_container_depth(&numeric_req),
                Some(257),
                "numeric over-limit request body must be exactly 257 containers deep"
            );
            let numeric_frame = RequestEnvelope::new(fixture.sid, Some(8), numeric_req)
                .to_msgpack()
                .expect("encode numeric outer envelope");
            RequestEnvelopeView::from_msgpack(&numeric_frame)
                .expect("numeric outer envelope strictly valid");
            harness.feed(&case, numeric_frame).await;
            match harness.wait_reply(&case).await {
                Some(Reply::Error(ErrorMirror { rid, error })) => {
                    assert_eq!(rid, Some(8), "{case}: numeric refusal rid not preserved");
                    assert_eq!(error, "request_depth_limit");
                }
                other => panic!("{case}: numeric over-depth req not refused: {other:?}"),
            }
            harness.assert_no_more_replies(&case);
            assert_eq!(
                fixture.executions() - exec_before,
                0,
                "depth refusals must not dispatch"
            );
            // Shallow valid control on the SAME loop: still dispatches.
            harness.feed(&case, ping_envelope(fixture.sid)).await;
            let ctrl = harness.wait_reply(&case).await;
            assert!(
                is_success(ctrl.as_ref()),
                "{case}: no control dispatch: {ctrl:?}"
            );
            assert_eq!(
                fixture.executions() - exec_before,
                1,
                "{case}: control ran once"
            );
            harness.assert_no_more_replies(&case);
            harness.shutdown(&case).await;
        });
    });
}

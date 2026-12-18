//! Trailing-byte strictness of the token-loop envelope and inner request.

use super::*;

/// A valid scope-permitted `DbRequest::Ping` envelope with one appended
/// trailing byte on the OUTER request-envelope frame must be refused as
/// `invalid_envelope` with zero handler executions. The seed is the
/// scope-permitted Ping envelope so any acceptance is isolated from
/// token-scope denial: if the trailing byte were accepted and dispatched,
/// the handler would run and a successful `pong` reply would appear.
#[test]
fn appended_trailing_byte_on_envelope_frame_is_refused_as_invalid_envelope() {
    let case = "appended trailing byte".to_owned();
    with_watchdog(case.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            let fixture = TokenFixture::open().await;
            // Scope-permitted Ping seed: any outer-frame acceptance leads
            // to a dispatched Ping, so a `SuccessReply`/pong is unambiguous
            // real acceptance evidence (never a token-scope denial).
            let mut frame = ping_envelope(fixture.sid);
            frame.push(0xFF);
            let case = format!("appended trailing byte; input={}", hex_head(&frame));
            let exec_before = fixture.executions();
            // Same valid fixture, one appended byte on the OUTER
            // RequestEnvelope frame. The input sender is kept alive (no
            // premature EOF) and the expected typed refusal is awaited
            // under the absolute deadline; if the byte is instead
            // accepted and the Ping dispatched as `SuccessReply`, this
            // red assertion fails with the REAL evidence below.
            let mut harness = open_loop(&fixture);
            harness.feed(&case, frame).await;
            match harness.wait_reply(&case).await {
                Some(Reply::Error(ErrorMirror { rid, error })) => {
                    assert_eq!(error, "invalid_envelope", "{case}: wrong refusal");
                    assert_eq!(rid, None, "{case}: malformed frame: no trusted rid");
                    assert_eq!(
                        fixture.executions() - exec_before,
                        0,
                        "{case}: refusal executed the handler"
                    );
                }
                other => {
                    panic!("{case}: trailing byte after the envelope was not refused: {other:?}")
                }
            }
            harness.shutdown(&case).await;
        });
    });
}

/// INNER strictness: a valid OUTER envelope whose `req` is the producer
/// `DbRequest::Ping` bytes plus ONE appended MessagePack nil byte must be
/// refused as `invalid_request` PRESERVING rid Some(7), ZERO executions,
/// then the same loop dispatches valid Ping (ignoring nil would pong).
#[test]
fn inner_req_trailing_byte_is_invalid_request_with_rid() {
    let case = "inner req trailing byte".to_owned();
    with_watchdog(case.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            let fixture = TokenFixture::open().await;
            let mut req = ping_request();
            req.push(0xC0); // one MessagePack nil byte appended to req ONLY
            let frame = RequestEnvelope::new(fixture.sid, Some(7), req)
                .to_msgpack()
                .expect("encode outer envelope");
            RequestEnvelopeView::from_msgpack(&frame).expect("outer envelope strictly valid");
            let exec_before = fixture.executions();
            let mut harness = open_loop(&fixture);
            harness.feed(&case, frame).await;
            match harness.wait_reply(&case).await {
                Some(Reply::Error(ErrorMirror { rid, error })) => {
                    assert_eq!(rid, Some(7), "{case}: trusted rid not preserved");
                    assert_eq!(error, "invalid_request", "{case}: wrong refusal");
                }
                other => panic!("{case}: inner trailing byte not refused: {other:?}"),
            }
            harness.assert_no_more_replies(&case);
            assert_eq!(
                fixture.executions() - exec_before,
                0,
                "{case}: refusal ran handler"
            );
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

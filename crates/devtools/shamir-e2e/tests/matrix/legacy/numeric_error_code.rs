//! Probe (c): a numeric request gets a numeric reply, and a numeric
//! request's ERROR reply is classified exactly as the design says — the
//! design-classified response CODE is asserted, not only that something
//! failed. Only what the real dual server does is asserted; no claim is
//! made about what an OLD (pre-dual) server would return.

use std::time::Duration;

use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::DbResponse;
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec as SniffCodec};
use shamir_query_types::wire::WireFaultCode;
use shamir_test_diag::FlakeGuard;

use crate::common::{boot, INVALID_NUMERIC, NUM_PING};
use crate::numeric::native_wire::RawNative;

/// Bound for the whole raw wire run and the shutdown await.
const AWAIT: Duration = Duration::from_secs(60);

/// Numeric Ping success reply: numeric-classified, and the decoded
/// payload is exactly the numeric Pong (the single byte 0x00 — `Pong`
/// owns numeric id 0).
fn assert_numeric_pong(rid: u8, res: &[u8]) {
    assert_eq!(
        sniff_root(res),
        Ok(SniffCodec::Numeric),
        "numeric ping reply {rid} is numeric-coded"
    );
    assert_eq!(
        res,
        crate::common::NUM_PONG,
        "numeric Pong body for rid {rid}"
    );
    let decoded =
        wire_decode::<DbResponse>(res).expect("numeric Pong decodes with the numeric decoder");
    assert!(
        matches!(decoded, DbResponse::Pong),
        "numeric Pong {rid} payload is Pong, got {decoded:?}"
    );
}

/// Numeric error reply, decoded strictly as the design's
/// `DbResponse::Error`: the numeric request classification holds, and
/// the design-classified CODE (not only "something failed") is
/// `invalid_request` with the numeric strict-decode diagnostic.
fn assert_numeric_error_classified(res: &[u8]) {
    assert_eq!(
        sniff_root(res),
        Ok(SniffCodec::Numeric),
        "error reply of a numeric request is numeric-coded"
    );
    let decoded = wire_decode::<DbResponse>(res).expect("numeric error decodes strictly");
    match decoded {
        DbResponse::Error { fault } => {
            assert_eq!(
                fault.code,
                WireFaultCode::InvalidRequest,
                "design-classified response code of a numeric request's error"
            );
        }
        other => panic!("expected DbResponse::Error, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_request_gets_numeric_reply_and_classified_error_code() {
    let guard = FlakeGuard::new("legacy numeric reply + classified error leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect + SCRAM handshake");
        // (i) a numeric request gets a numeric reply.
        let pong = raw.request(1, NUM_PING).expect("numeric ping reply");
        assert_numeric_pong(1, &pong.res);
        // (ii) the ERROR reply of a numeric request carries the
        // design-classified response code.
        let err = raw
            .request(2, INVALID_NUMERIC)
            .expect("numeric error reply");
        assert_numeric_error_classified(&err.res);
        // (iii) the session survives: the numeric codec still answers.
        let after = raw.request(3, NUM_PING).expect("numeric ping after error");
        assert_numeric_pong(3, &after.res);
        raw.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("numeric reply/error wire leg timeout")
        .expect("numeric reply/error wire leg panicked");
    guard.mark("raw wire assertions done");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
    guard.mark("shutdown done");
}

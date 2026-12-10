//! Probe (b): named and numeric operations interleaved over ONE native
//! connection never leak a codec from one message to the next.
//!
//! Per the design (`WIRE_BODY_CODEC.md`, the classification section): the
//! complete inner body is classified ONCE per message, one matching
//! decoder runs, and the reply is encoded with the codec of THAT request
//! — no retry under the other decoder, no codec borrowed from a
//! handshake or from the previous message. Each reply here is asserted
//! as payload — the named replies are compared byte for byte with the
//! pinned named Pong body, the numeric replies are decoded with
//! `wire_decode::<DbResponse>` (the numeric decoder) and asserted to be
//! `DbResponse::Pong`, on top of codec classification.

use std::time::Duration;

use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::DbResponse;
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec as SniffCodec};
use shamir_test_diag::FlakeGuard;

use super::fixture::captured_named_ping_body;
use crate::common::{boot, NAMED_PONG, NUM_PING, NUM_PONG};
use crate::numeric::native_wire::RawNative;

/// Bound for the whole raw wire run and the shutdown await.
const AWAIT: Duration = Duration::from_secs(60);

/// Assert one interleaved reply is `Pong` in the expected codec: the
/// named reply by exact bytes, the numeric reply through the numeric
/// decoder (`wire_decode`). Exact body bytes and the codec
/// classification are asserted for both.
fn assert_reply(rid: u8, expected_body: &[u8], expected_codec: SniffCodec, res: &[u8]) {
    assert_eq!(
        sniff_root(res),
        Ok(expected_codec),
        "reply {rid} classified as {expected_codec:?}"
    );
    assert_eq!(res, expected_body, "reply {rid} decoded payload bytes");
    match expected_codec {
        // The crate has no named decoder; the exact-bytes assertion above
        // against the pinned named Pong body IS the payload check.
        SniffCodec::Named => {}
        SniffCodec::Numeric => {
            let decoded = wire_decode::<DbResponse>(res)
                .expect("numeric reply decodes with the numeric decoder");
            assert!(
                matches!(decoded, DbResponse::Pong),
                "numeric reply {rid} payload is Pong, got {decoded:?}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn named_and_numeric_interleaved_on_one_connection_no_codec_leak() {
    let guard = FlakeGuard::new("legacy mixed-codec one-connection leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect + SCRAM handshake");
        // Interleave NAMED / NUMERIC / NAMED / NUMERIC over ONE
        // connection; every reply must be encoded in the codec of ITS
        // OWN request. (The handshake itself was neither named nor
        // numeric DB traffic — no codec may be borrowed from it.)
        let r1 = raw
            .request(1, captured_named_ping_body())
            .expect("captured old named ping reply");
        assert_reply(1, NAMED_PONG, SniffCodec::Named, &r1.res);
        let r2 = raw.request(2, NUM_PING).expect("numeric ping reply");
        assert_reply(2, NUM_PONG, SniffCodec::Numeric, &r2.res);
        let r3 = raw
            .request(3, captured_named_ping_body())
            .expect("captured old named ping reply again");
        assert_reply(3, NAMED_PONG, SniffCodec::Named, &r3.res);
        let r4 = raw.request(4, NUM_PING).expect("numeric ping reply again");
        assert_reply(4, NUM_PONG, SniffCodec::Numeric, &r4.res);
        raw.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("mixed-codec wire leg timeout")
        .expect("mixed-codec wire leg panicked");
    guard.mark("raw wire assertions done");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
    guard.mark("shutdown done");
}

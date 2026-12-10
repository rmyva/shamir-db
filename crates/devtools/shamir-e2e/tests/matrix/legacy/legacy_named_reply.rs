//! Probe (a)+(d): the COMMITTED captured old named client body receives
//! its legacy named reply on the dual server, byte-exact on the wire.
//!
//! The named client default is what ships today; this leg pins the
//! compatibility promise that the numeric rollout never changes what an
//! old named body gets back. Strict-mode refusal is kept in its separate
//! decoder oracle; this live-server leg is positive compatibility evidence.

use std::time::Duration;

use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::DbRequest;
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec as SniffCodec};

use shamir_test_diag::FlakeGuard;

use super::fixture::captured_named_ping_body;
use crate::common::{boot, NAMED_PONG, NUM_PING};
use crate::numeric::native_wire::RawNative;

/// Bound for the whole raw wire run and the shutdown await.
const AWAIT: Duration = Duration::from_secs(60);

/// Assert the exact named Ping/Pong envelope bytes for one request id,
/// given the raw reply envelope bytes (unprefixed, as read by
/// `native_wire`). Named reply envelope: fixmap2(0x82), "rid" fixint,
/// "res" bin8(N) + N bytes. Recount: 1 + 4 + 1 + 4 + 2 + N.
fn assert_named_pong_envelope(rid: u8, body: &[u8], reply_envelope: &[u8]) {
    let mut expected = vec![
        0x82, 0xa3, b'r', b'i', b'd', rid, 0xa3, b'r', b'e', b's', 0xc4,
    ];
    expected.push(body.len() as u8);
    expected.extend_from_slice(body);
    assert_eq!(
        reply_envelope, expected,
        "legacy named reply envelope bytes for rid {rid}"
    );
    assert_eq!(
        reply_envelope.len(),
        1 + 4 + 1 + 4 + 2 + body.len(),
        "envelope length recount"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn captured_named_fixture_gets_legacy_named_reply() {
    let guard = FlakeGuard::new("legacy captured named fixture leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect + SCRAM handshake");
        let fixture = captured_named_ping_body();
        assert_eq!(fixture, NAMED_PING);
        let numeric = raw.request(0, NUM_PING).expect("numeric success control");
        assert_eq!(numeric.res, crate::common::NUM_PONG);
        assert_eq!(
            wire_decode::<DbRequest>(NUM_PING).expect("numeric request decode"),
            DbRequest::Ping
        );
        assert_eq!(
            rmp_serde::from_slice::<DbRequest>(fixture).expect("legacy named decode"),
            DbRequest::Ping,
            "named decoder accepts the captured old-client request"
        );
        let reply = raw.request(1, fixture).expect("legacy named reply");
        // Decoded payload, not only status: the reply body is exactly the
        // named Pong, and the reply envelope is the named shape.
        assert_named_pong_envelope(1, NAMED_PONG, &reply.res_envelope_bytes);
        assert_eq!(
            reply.res, NAMED_PONG,
            "captured old named body gets the legacy named Pong body"
        );
        assert_eq!(
            sniff_root(&reply.res),
            Ok(SniffCodec::Named),
            "legacy reply classifies as named"
        );
        // The session survives with the client default intact: a second
        // captured body is answered identically.
        let again = raw.request(2, fixture).expect("second legacy named reply");
        assert_named_pong_envelope(2, NAMED_PONG, &again.res_envelope_bytes);
        assert_eq!(again.res, NAMED_PONG, "second legacy named Pong body");
        raw.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("legacy named wire leg timeout")
        .expect("legacy named wire leg panicked");
    guard.mark("raw wire assertions done");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
    guard.mark("shutdown done");
}

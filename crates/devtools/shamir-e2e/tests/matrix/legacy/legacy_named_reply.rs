//! A captured named request is rejected by this numeric-only server before
//! any mutation. Its refusal uses the role-1 positional response envelope,
//! with the numeric DB error `invalid_request` / `numeric request required`.

use std::time::Duration;

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_test_diag::FlakeGuard;

use super::fixture::captured_named_ping_body;
use crate::common::{boot, NUM_PING, NUM_PONG};
use crate::numeric::native_wire::RawNative;

const AWAIT: Duration = Duration::from_secs(60);
const LEGACY_NAMED_PING: &[u8] = &[0x81, 0xa2, b'o', b'p', 0xa4, b'p', b'i', b'n', b'g'];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn captured_named_fixture_is_refused_with_numeric_error_envelope() {
    let guard = FlakeGuard::new("numeric-only named refusal leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect + SCRAM handshake");
        let fixture = captured_named_ping_body();
        assert_eq!(fixture, LEGACY_NAMED_PING);
        let refusal = decode_db_request(fixture)
            .expect_err("numeric-only decoder refuses the captured named Ping");
        assert_eq!(
            refusal.to_string(),
            "named body refused by the numeric-only grammar: numeric request required"
        );

        let numeric = raw.request(0, NUM_PING).expect("numeric success control");
        assert_eq!(numeric.res, NUM_PONG);
        let reply = raw.request(1, fixture).expect("named request refusal");
        let envelope = ResponseEnvelope::from_msgpack(&reply.res_envelope_bytes)
            .expect("numeric response envelope role 1");
        assert_eq!(envelope.request_id, Some(1));
        let response = shamir_query_types::wire::codec::wire_decode::<
            shamir_query_types::wire::DbResponse,
        >(&envelope.res)
        .expect("numeric refusal body decodes");
        assert!(matches!(
            response,
            shamir_query_types::wire::DbResponse::Error { ref fault }
                if fault.code == shamir_query_types::wire::WireFaultCode::InvalidRequest
        ));
        raw.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("numeric-only named refusal timeout")
        .expect("numeric-only named refusal panicked");
    guard.mark("refusal assertions done");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
}

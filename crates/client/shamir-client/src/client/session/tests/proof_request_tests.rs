//! Sequence-number and rid-demultiplexing acceptance tests over the real
//! `ping` roundtrip path (proof frames on the wire, duplex pipes, no mocks).

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::crypto::derive_session_hmac_key;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::handle::SessionHandle;
use shamir_query_types::hmac::compute_tag_hex;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::DbRequest;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use tokio::io::{duplex, DuplexStream};

use crate::client::{
    LifecycleHooks, TestRequestFrame, TEST_CONNECTION_NONCE, TEST_GENERATION,
    TEST_GENERATION_NONCE, TEST_HANDLE, TEST_INTERNAL_IDENTITY,
};
use crate::error::ClientError;
use crate::{Client, DbResponse};

fn setup(timeout: Option<Duration>) -> (Client, DuplexStream, DuplexStream) {
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);
    let client =
        Client::for_test_with_timeout(s2c_client, c2s_client, LifecycleHooks::default(), timeout);
    (client, c2s_server, s2c_server)
}

async fn write_pong(server_out: &mut DuplexStream, rid: u32) {
    let payload = wire_encode(&DbResponse::Pong).expect("pong encode");
    let bytes = ResponseEnvelope::ok(Some(rid), payload)
        .to_msgpack()
        .expect("response encode");
    write_frame(server_out, &bytes)
        .await
        .expect("write response");
}

fn check_header(frame: &TestRequestFrame) {
    assert!(
        frame.proof_valid(),
        "every request must carry a valid proof"
    );
    assert_eq!(
        frame.handle_digest,
        *SessionHandle::from_bytes(TEST_HANDLE).digest().as_bytes()
    );
    assert_eq!(frame.generation, TEST_GENERATION);
    assert_eq!(frame.connection_nonce, TEST_CONNECTION_NONCE);
    assert_eq!(frame.generation_nonce, TEST_GENERATION_NONCE);
    assert_eq!(
        frame.req,
        wire_encode(&DbRequest::Ping).expect("ping encode")
    );
}

#[tokio::test]
async fn concurrent_requests_claim_sequence_numbers_in_write_order_and_reply_by_rid() {
    let (client, mut server_in, mut server_out) = setup(None);
    let client = Arc::new(client);
    let first = {
        let c = Arc::clone(&client);
        tokio::spawn(async move { c.ping().await })
    };
    let second = {
        let c = Arc::clone(&client);
        tokio::spawn(async move { c.ping().await })
    };

    let frame_one_bytes = read_frame(&mut server_in, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("first request");
    let frame_two_bytes = read_frame(&mut server_in, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("second request");
    let one = TestRequestFrame::from_msgpack(&frame_one_bytes).expect("proof frame");
    let two = TestRequestFrame::from_msgpack(&frame_two_bytes).expect("proof frame");

    assert_eq!(one.sequence, 0, "sequences are claimed in write order");
    assert_eq!(two.sequence, 1, "sequences are claimed in write order");
    let rid_one = one.request_id.expect("first rid");
    let rid_two = two.request_id.expect("second rid");
    assert_ne!(rid_one, rid_two, "concurrent requests need distinct rids");
    check_header(&one);
    check_header(&two);

    // Answer OUT of order: the second rid first.
    write_pong(&mut server_out, rid_two).await;
    second.await.expect("task").expect("second ping");
    write_pong(&mut server_out, rid_one).await;
    first.await.expect("task").expect("first ping");

    assert!(
        !client
            .lifecycle_for_test()
            .pending
            .map
            .contains_sync(&rid_one),
        "the first rid must be gone from the pending map"
    );
    assert!(
        !client
            .lifecycle_for_test()
            .pending
            .map
            .contains_sync(&rid_two),
        "the second rid must be gone from the pending map"
    );
}

#[tokio::test]
async fn lost_reply_is_an_unknown_outcome_and_is_never_retried() {
    let ready = Duration::from_millis(50);
    let (client, mut server_in, mut server_out) = setup(Some(ready));

    let lost = client.ping();
    let server = async {
        let bytes = read_frame(&mut server_in, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("first request");
        TestRequestFrame::from_msgpack(&bytes).expect("proof frame")
    };
    let (result, lost_frame) = tokio::join!(lost, server);
    assert!(
        matches!(result, Err(ClientError::RequestTimeout(d, _)) if d == ready),
        "expected RequestTimeout({ready:?}), got {result:?}"
    );
    assert_eq!(lost_frame.sequence, 0);
    assert!(lost_frame.proof_valid());
    let lost_rid = lost_frame.request_id.expect("rid");

    // No automatic retry: no second request may reach the server.
    let raced = tokio::time::timeout(
        Duration::from_millis(100),
        read_frame(&mut server_in, MAX_FRAME_SIZE_DEFAULT),
    )
    .await;
    assert!(
        raced.is_err(),
        "a request whose reply was lost must never be resent automatically"
    );

    // A LATE reply for the lost rid is simply dropped by the client.
    write_pong(&mut server_out, lost_rid).await;

    // The next request consumes exactly one new sequence number.
    let next = client.ping();
    let server = async {
        let bytes = read_frame(&mut server_in, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("second request");
        let frame = TestRequestFrame::from_msgpack(&bytes).expect("proof frame");
        write_pong(&mut server_out, frame.request_id.expect("rid")).await;
        frame
    };
    let (result, next_frame) = tokio::join!(next, server);
    result.expect("second ping");
    assert_eq!(
        next_frame.sequence, 1,
        "the lost request consumed exactly one sequence number"
    );
    assert_ne!(
        next_frame.request_id, lost_frame.request_id,
        "the retry must use a fresh rid"
    );
    let next_rid = next_frame.request_id.expect("rid");
    assert!(
        !client
            .lifecycle_for_test()
            .pending
            .map
            .contains_sync(&lost_rid),
        "the lost rid must not linger in the pending map"
    );
    assert!(
        !client
            .lifecycle_for_test()
            .pending
            .map
            .contains_sync(&next_rid),
        "the answered rid must be gone from the pending map"
    );
}

/// The public tag is the one the client puts on the requests it signs itself.
#[tokio::test]
async fn hmac_tag_hex_is_keyed_by_the_session_identity() {
    let (client, _server_in, _server_out) = setup(None);
    let key = derive_session_hmac_key(&TEST_INTERNAL_IDENTITY);
    assert_eq!(
        client.hmac_tag_hex(b"canonical"),
        compute_tag_hex(&key, b"canonical")
    );
}

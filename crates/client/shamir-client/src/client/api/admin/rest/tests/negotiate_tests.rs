//! REST-session grant negotiation (#2618): `open_rest_session` negotiates
//! from the REST grant's OWN announced `[min,max]` range, before the session
//! is handed out — a grant that announces nothing or a disjoint range refuses
//! the session with the typed error, never the connection's negotiated major.

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::time::UnixNanos;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use tokio::io::duplex;

use crate::client::{LifecycleHooks, TestRequestFrame};
use crate::error::ClientError;
use crate::{Client, DbRequest, DbResponse};

const AUTHORITY: &str = "db.example:7331";
const SERVER_VERSION: u64 = 7;
const TEST_PIN: [u8; 32] = [0x71; 32];

fn now_ns() -> u64 {
    UnixNanos::try_now().expect("clock").as_u64()
}

/// Hand the client the `RestSessionOpened` reply for its first (id-keyed)
/// application frame, with `query_version_min`/`query_version_max` in the
/// grant.
async fn answer_open_session(
    server_r: &mut tokio::io::DuplexStream,
    server_w: &mut tokio::io::DuplexStream,
    query_version_min: Option<u8>,
    query_version_max: Option<u8>,
) {
    let frame_bytes = read_frame(server_r, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("open session request");
    let frame = TestRequestFrame::from_msgpack(&frame_bytes).expect("proof frame");
    assert!(frame.proof_valid());
    let payload = wire_encode(&DbResponse::RestSessionOpened {
        handle: vec![0x21; 32],
        generation: 1,
        generation_nonce: vec![0x22; 32],
        certificate_sha256: vec![0x23; 32],
        expires_at_ns: now_ns().saturating_add(3600 * 1_000_000_000),
        query_version_min,
        query_version_max,
    })
    .expect("reply encode");
    let bytes = ResponseEnvelope::ok(frame.request_id, payload)
        .to_msgpack()
        .expect("envelope encode");
    write_frame(server_w, &bytes).await.expect("write reply");
}

/// Answer the open-session request and issue one nonce for each `prepare`.
async fn answer_open_session_and_nonces(
    mut server_r: tokio::io::DuplexStream,
    mut server_w: tokio::io::DuplexStream,
    query_version_min: Option<u8>,
    query_version_max: Option<u8>,
) {
    answer_open_session(
        &mut server_r,
        &mut server_w,
        query_version_min,
        query_version_max,
    )
    .await;

    for nonce_byte in [0x24, 0x25] {
        let frame_bytes = read_frame(&mut server_r, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("issue REST nonces request");
        let frame = TestRequestFrame::from_msgpack(&frame_bytes).expect("proof frame");
        assert!(frame.proof_valid());
        let payload = wire_encode(&DbResponse::RestNoncesIssued {
            nonces: vec![nonce_byte; 32],
            ttl_ms: 30_000,
        })
        .expect("reply encode");
        let bytes = ResponseEnvelope::ok(frame.request_id, payload)
            .to_msgpack()
            .expect("envelope encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write reply");
    }
}

/// A grant disjoint from this client's `[5,5]` range refuses the session
/// with the typed error that names both ranges.
#[tokio::test]
async fn a_disjoint_rest_grant_refuses_the_session_with_the_typed_error() {
    let (s2c_client, mut s2c_server) = duplex(64 * 1024);
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let client = Client::for_test_with_pin(
        s2c_client,
        c2s_client,
        LifecycleHooks::default(),
        TEST_PIN,
        SERVER_VERSION,
        None,
    );

    let server_task = tokio::spawn(async move {
        answer_open_session(&mut c2s_server, &mut s2c_server, Some(1), Some(2)).await;
    });

    let result = client.open_rest_session(AUTHORITY).await;
    let Err(error) = result else {
        panic!("a disjoint REST grant must refuse the session");
    };
    match error {
        ClientError::QueryVersionIncompatible {
            client_min: 5,
            client_max: 5,
            server_min: Some(1),
            server_max: Some(2),
        } => {}
        other => panic!("expected QueryVersionIncompatible, got {other:?}"),
    }
    server_task.await.expect("server task");
}

/// A compatible grant negotiates from the GRANT, not the connection: the
/// session carries the grant's highest common major while the test client's
/// own connection slot stays at its 0 default.
#[tokio::test]
async fn a_compatible_rest_grant_negotiates_from_the_grant_not_the_connection() {
    let (s2c_client, mut s2c_server) = duplex(64 * 1024);
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let client = Client::for_test_with_pin(
        s2c_client,
        c2s_client,
        LifecycleHooks::default(),
        TEST_PIN,
        SERVER_VERSION,
        None,
    );
    assert_eq!(client.server_query_version(), 0);

    let server_task = tokio::spawn(async move {
        answer_open_session(&mut c2s_server, &mut s2c_server, Some(5), Some(5)).await;
    });

    let session = client
        .open_rest_session(AUTHORITY)
        .await
        .expect("compatible REST grant must open the session");
    assert_eq!(session.query_version(), 5);
    // The value came from the GRANT's negotiation, not the connection's.
    assert_eq!(client.server_query_version(), 0);
    server_task.await.expect("server task");
}

/// Red before (#2838): without a nonce the write itself never left, and the
/// error said that it may have been applied.
#[tokio::test]
async fn a_write_that_got_no_nonce_was_not_sent() {
    let (s2c_client, mut s2c_server) = duplex(64 * 1024);
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let client = Client::for_test_with_pin(
        s2c_client,
        c2s_client,
        LifecycleHooks::default(),
        TEST_PIN,
        SERVER_VERSION,
        None,
    );
    let server_task = tokio::spawn(async move {
        answer_open_session(&mut c2s_server, &mut s2c_server, Some(5), Some(5)).await;
        let frame_bytes = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("issue REST nonces request");
        let frame = TestRequestFrame::from_msgpack(&frame_bytes).expect("proof frame");
        let payload = wire_encode(&DbResponse::Pong).expect("reply encode");
        let bytes = ResponseEnvelope::ok(frame.request_id, payload)
            .to_msgpack()
            .expect("envelope encode");
        write_frame(&mut s2c_server, &bytes)
            .await
            .expect("write reply");
        // The next request loses its connection.
        read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("issue REST nonces request");
    });
    let Err(unnamed) = client.open_rest_session("DB.example").await else {
        panic!("the authority is not canonical");
    };
    let session = client
        .open_rest_session(AUTHORITY)
        .await
        .expect("compatible REST grant must open the session");
    let mut batch = Batch::new();
    batch.create_db("d", ddl::create_db("shop"));
    let write = DbRequest::Execute {
        query_version: 1,
        db: "app".to_owned(),
        batch: batch.try_build().expect("batch"),
    };

    let mut errors = vec![unnamed];
    for _ in 0..2 {
        match session.prepare(&client, &write).await {
            Ok(_) => panic!("no nonce was issued"),
            Err(error) => errors.push(error),
        }
    }

    assert!(
        matches!(
            errors.as_slice(),
            [
                ClientError::NotSent(_),
                ClientError::NotSent(_),
                ClientError::ConnectionClosed(..)
            ]
        ),
        "{errors:?}"
    );
    for error in errors {
        assert!(!error.is_outcome_unknown(), "{error}");
    }
    server_task.await.expect("server task");
}

/// `prepare` stamps the negotiated major on the encoded body (#2618) and
/// leaves requests without a query-version member unchanged.
#[tokio::test]
async fn prepare_stamps_the_negotiated_major_over_the_callers_request() {
    let (s2c_client, s2c_server) = duplex(64 * 1024);
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let client = Client::for_test_with_pin(
        s2c_client,
        c2s_client,
        LifecycleHooks::default(),
        TEST_PIN,
        SERVER_VERSION,
        None,
    );
    let server_task = tokio::spawn(answer_open_session_and_nonces(
        c2s_server,
        s2c_server,
        Some(5),
        Some(5),
    ));
    let session = client
        .open_rest_session(AUTHORITY)
        .await
        .expect("compatible REST grant must open the session");
    assert_eq!(session.query_version(), 5);

    let batch = Batch::new().try_build().expect("empty batch");
    let request = DbRequest::Execute {
        query_version: 1,
        db: "app".to_owned(),
        batch,
    };
    let prepared = session.prepare(&client, &request).await.expect("prepare");
    let stamped = decode_db_request(&prepared.body).expect("the stamped body decodes");
    match stamped {
        DbRequest::Execute {
            query_version: 5, ..
        } => {}
        other => panic!("expected the negotiated major 5 on the wire, got {other:?}"),
    }

    let bare = DbRequest::TxRollback {
        db: "app".to_owned(),
        tx_handle: 7,
    };
    let prepared = session.prepare(&client, &bare).await.expect("prepare bare");
    let decoded = decode_db_request(&prepared.body).expect("decode");
    assert!(matches!(decoded, DbRequest::TxRollback { db, tx_handle: 7 } if db == "app"));
    server_task.await.expect("server task");
}

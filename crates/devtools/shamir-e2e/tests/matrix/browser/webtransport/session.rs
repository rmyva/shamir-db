//! A session over the browser-profile QUIC listener (WebTransport, binding
//! mode 0x02).

use shamir_client::builder::batch::Batch;
use shamir_client::builder::dict::FieldResolver;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::Client;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::db_message::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_scram_test_support::{v2_scram_exchange_bound, Binding, HeldSession};
use shamir_transport_quic::limits;
use shamir_transport_tcp::tls::{EXPORTER_CONTEXT, EXPORTER_LABEL};
use shamir_transport_tcp::{read_frame, write_frame};

use super::client::{closed_with, login, quic_with_alpn, Stream, AWAIT};
use crate::common::{
    boot, create_db_and_items, options, repo_field_dict, NUM_PING, NUM_PONG, PASSWORD, USERNAME,
};

/// One inserted row's 64 KiB blob: 96 rows build a ~6 MiB `Execute` body,
/// far past the pre-login 64 KiB and old 2 MiB windows.
const ROWS: usize = 96;
const ROW_BYTES: usize = 64 * 1024;
/// Native frame ceiling (16 MiB): the reply itself is a small batch ack.
const MAX_FRAME: usize = 16 * 1024 * 1024;

async fn ping(stream: &mut Stream, request: Vec<u8>) {
    write_frame(stream, &request).await.expect("write ping");
    let reply = tokio::time::timeout(AWAIT, read_frame(stream, 64 * 1024))
        .await
        .expect("a reply")
        .expect("read reply");
    let envelope = ResponseEnvelope::from_msgpack(&reply).expect("response envelope");
    assert_eq!(envelope.res, NUM_PONG);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_webtransport_session_logs_in_and_serves_requests() {
    let matrix = boot().await;
    let (session, mut stream, held) = login(matrix.quic_browser).await;

    for request_id in 1..=3 {
        ping(&mut stream, held.request(request_id, NUM_PING.to_vec())).await;
    }

    session.connection.close(0u32.into(), b"");
    matrix.shutdown().await;
}

/// The client ends the session by finishing its CONNECT stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ending_the_request_stream_ends_the_connection() {
    let matrix = boot().await;
    let (mut session, _stream, _held) = login(matrix.quic_browser).await;

    session.request.finish().expect("finish");

    assert_eq!(closed_with(&session.connection).await, 0x100);
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopping_server_closes_the_webtransport_session() {
    let matrix = boot().await;
    let (session, _stream, _held) = login(matrix.quic_browser).await;

    matrix.shutdown().await;

    assert_eq!(closed_with(&session.connection).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_native_client_does_not_speak_to_the_browser_listener() {
    let matrix = boot().await;

    let refused = Client::connect_quic(options(matrix.quic_browser)).await;

    assert!(refused.is_err(), "ALPN differs");
    matrix.shutdown().await;
}

// --- shared big-request legs --------------------------------------------------

/// The ~6 MiB `DbRequest::Execute`: one batch of [`ROWS`] blob rows,
/// lowered through the repo's local field dictionary (numeric field-ID
/// wire §B, as in `matrix/numeric/subscription.rs`).
fn big_insert_body(db: &str, dict: &dyn FieldResolver) -> Vec<u8> {
    let blob = "x".repeat(ROW_BYTES);
    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_insert(
            "ins",
            insert("items")
                .rows((0..ROWS).map(|n| doc! { "n" => n as i64, "blob" => blob.clone() })),
            dict,
        )
        .expect("insert build");
    wire_encode(&DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch: batch.build(),
    })
    .expect("request body encode")
}

/// The serving leg shared by the native and the browser session: ping,
/// require the server's post-login `MAX_DATA` lift — quinn sends MAX_DATA
/// when the window expands, BEFORE the big write, so its presence here
/// distinguishes the lift from anything triggered by draining a large
/// request — then one ~6 MiB `Execute` and a valid reply.
async fn serve_big_request(
    connection: &quinn::Connection,
    stream: &mut Stream,
    held: &HeldSession,
    body: Vec<u8>,
) {
    ping(stream, held.request(1, NUM_PING.to_vec())).await;
    assert!(
        connection.stats().frame_rx.max_data > 0,
        "the server lifted the receive window after login"
    );
    write_frame(stream, &held.request(2, body))
        .await
        .expect("write execute");
    let reply = tokio::time::timeout(AWAIT, read_frame(stream, MAX_FRAME))
        .await
        .expect("a reply")
        .expect("read reply");
    let envelope = ResponseEnvelope::from_msgpack(&reply).expect("response envelope");
    let response: DbResponse = wire_decode(&envelope.res).expect("db response");
    let DbResponse::Batch { response } = response else {
        panic!("the insert batch executed: {response:?}");
    };
    assert!(
        response.results.contains_key(&OpSlot(0)),
        "the insert op's slot is in the reply"
    );
}

/// The fixture database, its `items` dictionary and the ~6 MiB body:
/// the setup client registers `n`/`blob` over the NATIVE listener so the
/// raw leg's insert lowers its field names.
async fn big_body(matrix: &crate::common::Matrix, db: &str) -> Vec<u8> {
    let client = Client::connect_quic(options(matrix.quic))
        .await
        .expect("setup client");
    create_db_and_items(&client, db).await;
    let dict = repo_field_dict(&client, db, "main", &["n", "blob"]).await;
    client.close().await;
    let body = big_insert_body(db, dict.as_ref());
    assert!(body.len() >= 6 * 1024 * 1024, "body is ~6 MiB");
    body
}

/// The NATIVE QUIC listener serves a request bigger than the pre-login
/// window once the login lifted it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_native_quic_session_serves_a_request_bigger_than_the_pre_login_window() {
    const DB: &str = "quic_big_native";
    let matrix = boot().await;
    let body = big_body(&matrix, DB).await;

    let connection = quic_with_alpn(matrix.quic, limits::ALPN).await;
    let mut exporter = [0u8; 32];
    connection
        .export_keying_material(&mut exporter, EXPORTER_LABEL, EXPORTER_CONTEXT)
        .expect("tls exporter");
    let (send, recv) = connection.open_bi().await.expect("stream");
    let mut stream = tokio::io::join(recv, send);
    let binding = Binding {
        transport: TransportKind::Quic,
        mode: BindingMode::TlsExporter,
        exporter,
    };
    let held = v2_scram_exchange_bound(&mut stream, USERNAME, PASSWORD, binding, None).await;

    serve_big_request(&connection, &mut stream, &held, body).await;
    connection.close(0u32.into(), b"");
    matrix.shutdown().await;
}

/// The WebTransport session serves the same big request: the browser
/// listener lifts the window on login too, and the 6 MiB body rides the
/// session's stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_webtransport_session_serves_a_request_bigger_than_the_pre_login_window() {
    const DB: &str = "quic_big_browser";
    let matrix = boot().await;
    let body = big_body(&matrix, DB).await;

    let (session, mut stream, held) = login(matrix.quic_browser).await;
    serve_big_request(&session.connection, &mut stream, &held, body).await;

    session.connection.close(0u32.into(), b"");
    matrix.shutdown().await;
}

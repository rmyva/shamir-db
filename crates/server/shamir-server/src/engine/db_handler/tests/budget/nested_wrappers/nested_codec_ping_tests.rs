//! Body-codec byte pinning for the raw native decode path
//! (`ShamirDbHandler::handle_decoded`): numeric replies match `wire_encode`
//! and strict `wire_decode` recovers the exact `DbResponse`.

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};
use std::sync::Arc;

use crate::byte_budget::{run_with_guard_slot, stash_serialized_response};
use crate::db_handler::handler::ShamirDbHandler;

fn session(superuser: bool) -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(superuser, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

async fn handler() -> ShamirDbHandler {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    ShamirDbHandler::new(Arc::new(db))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_codec_status_non_superuser_numeric_error_bytes_are_exact() {
    let handler = handler().await;
    let bytes = handler
        .handle_decoded(
            &session(false),
            DbRequest::Status,
            &ConnectionServices::without_push(0),
            BodyCodec::Numeric,
        )
        .await
        .expect("status refusal encodes");
    let expected = wire_encode(&crate::db_handler::db_error_response(
        "permission_denied".to_string(),
        "status requires superuser".to_string(),
    ))
    .expect("numeric error oracle encodes");
    assert_eq!(bytes, expected);
    let decoded: DbResponse = wire_decode(&bytes).expect("decode error reply");
    assert!(
        matches!(decoded, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::AccessDenied)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_codec_ping_numeric_reply_matches_wire_encode_oracle_and_roundtrips() {
    let handler = handler().await;
    let bytes = handler
        .handle_decoded(
            &session(false),
            DbRequest::Ping,
            &ConnectionServices::without_push(0),
            BodyCodec::Numeric,
        )
        .await
        .expect("ping reply encodes");
    // Declaration order: `Pong` is variant 0 of `DbResponse` (root oracle).
    let expected = wire_encode(&DbResponse::Pong).expect("numeric oracle encodes");
    assert_eq!(bytes, expected);
    let decoded: DbResponse = wire_decode(&bytes).expect("numeric roundtrip decodes strictly");
    assert!(matches!(decoded, DbResponse::Pong));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_codec_numeric_ping_reply_ignores_stale_numeric_stash_bytes() {
    let handler = handler().await;
    // A stale Numeric encoding from a previous response must not be served for this request.
    let reply = run_with_guard_slot(async {
        stash_serialized_response(
            wire_encode(&DbResponse::Pong).expect("numeric stash bytes"),
            BodyCodec::Numeric,
        );
        handler
            .handle_decoded(
                &session(false),
                DbRequest::Ping,
                &ConnectionServices::without_push(0),
                BodyCodec::Numeric,
            )
            .await
            .expect("numeric ping reply encodes")
    })
    .await;
    let numeric = wire_encode(&DbResponse::Pong).expect("numeric oracle encodes");
    assert_eq!(reply, numeric);
}

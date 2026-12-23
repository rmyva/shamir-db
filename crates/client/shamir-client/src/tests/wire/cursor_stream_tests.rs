//! FG-5c wire half: the client publishes the assigned cursor id BEFORE the
//! first `FetchNext` frame leaves the demux, proven against an emulated
//! server over `Client::for_test` duplex pipes.

use std::num::NonZeroU32;

use futures::StreamExt;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_builder::query::Query;
use shamir_query_types::read::QueryResult;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse};
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};

use crate::client::TestRequestFrame;
use crate::Client;

#[tokio::test]
async fn empty_first_page_publishes_cursor_before_fetch_completes() {
    let (client_io, mut server_io) = tokio::io::duplex(65536);
    let (reader, writer) = tokio::io::split(client_io);
    let client = Client::for_test(reader, writer, crate::client::LifecycleHooks::default());
    let mut stream = client.stream_cursor(
        "db",
        Query::from("items").unwrap_build(),
        2,
        // §B.6 scope fence; the client cannot yet learn the dictionary
        // incarnation itself (owner decision pending), so the test supplies
        // the repo scope directly.
        vec![shamir_query_types::read::ScopeTable {
            repo: "db".into(),
            incarnation: vec![0u8; 16],
        }],
    );
    {
        let server = async {
            let frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT)
                .await
                .expect("create");
            let req = TestRequestFrame::from_msgpack(&frame).expect("envelope");
            let page = DbResponse::CursorPage {
                cursor_id: CursorId(19),
                page: Box::new(QueryResult::records_only(vec![])),
                has_more: true,
            };
            let payload = wire_encode(&page).expect("page");
            let reply = ResponseEnvelope::ok(req.request_id, payload)
                .to_msgpack()
                .expect("response");
            write_frame(&mut server_io, &reply).await.expect("write");
            let fetch = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT)
                .await
                .expect("fetch");
            let envelope = TestRequestFrame::from_msgpack(&fetch).expect("fetch envelope");
            assert!(matches!(
                wire_decode::<DbRequest>(&envelope.req).unwrap(),
                DbRequest::FetchNext {
                    page_size: Some(2),
                    ..
                }
            ));
        };
        let next = stream.next();
        tokio::pin!(next);
        tokio::select! {
            _ = server => {},
            result = &mut next => panic!("unexpected stream result: {result:?}"),
        }
    }
    assert_eq!(stream.cursor_id(), Some(CursorId(19)));
}

#[tokio::test]
async fn a_page_size_set_on_the_stream_is_asked_for() {
    let (client_io, mut server_io) = tokio::io::duplex(65536);
    let (reader, writer) = tokio::io::split(client_io);
    let client = Client::for_test(reader, writer, crate::client::LifecycleHooks::default());
    let mut stream = client.stream_cursor(
        "db",
        Query::from("items").unwrap_build(),
        2,
        vec![shamir_query_types::read::ScopeTable {
            repo: "db".into(),
            incarnation: vec![0u8; 16],
        }],
    );
    stream.set_page_size(NonZeroU32::new(5).expect("nonzero"));
    let server = async {
        let frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("create");
        let req = TestRequestFrame::from_msgpack(&frame).expect("envelope");
        assert!(matches!(
            wire_decode::<DbRequest>(&req.req).unwrap(),
            DbRequest::CreateCursor { page_size: 5, .. }
        ));
    };
    let next = stream.next();
    tokio::pin!(next);
    tokio::select! {
        _ = server => {},
        result = &mut next => panic!("unexpected stream result: {result:?}"),
    }
}

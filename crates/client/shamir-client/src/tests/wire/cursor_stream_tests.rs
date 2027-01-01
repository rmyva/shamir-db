//! FG-5c wire half: the client publishes the assigned cursor id BEFORE the
//! first `FetchNext` frame leaves the demux, proven against an emulated
//! server over `Client::for_test` duplex pipes.

use std::num::NonZeroU32;
use std::time::Duration;

use futures::StreamExt;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_builder::query::Query;
use shamir_query_types::read::{Pagination, QueryRecord, QueryResult};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse, WireFault, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_types::types::value::QueryValue;

use crate::client::TestRequestFrame;
use crate::{Client, ClientError};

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

#[tokio::test]
async fn a_cursor_without_a_usable_fence_is_refused_before_it_is_sent() {
    let short = shamir_query_types::read::ScopeTable {
        repo: "main".into(),
        incarnation: vec![0u8; 15],
    };
    for scopes in [Vec::new(), vec![short]] {
        let (client_io, mut server_io) = tokio::io::duplex(65536);
        let (reader, writer) = tokio::io::split(client_io);
        let client = Client::for_test(reader, writer, crate::client::LifecycleHooks::default());
        let mut stream = client.stream_cursor("db", Query::from("items").unwrap_build(), 2, scopes);
        let refused = tokio::select! {
            frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT) => {
                panic!("a request left: {frame:?}")
            }
            item = stream.next() => item,
        };
        let Some(Err(error)) = refused else {
            panic!("the fence must be refused: {refused:?}");
        };
        assert!(matches!(error, ClientError::NotSent(_)), "{error:?}");
        assert!(!error.is_outcome_unknown(), "{error}");
    }
}

#[tokio::test]
async fn smaller_page_retry_after_refusal_does_not_skip_rows() {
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
    let server = tokio::spawn(async move {
        let create_frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("create");
        let create = TestRequestFrame::from_msgpack(&create_frame).expect("create envelope");
        let first_page = DbResponse::CursorPage {
            cursor_id: CursorId(19),
            page: Box::new(QueryResult::records_only(vec![])),
            has_more: true,
        };
        let payload = wire_encode(&first_page).expect("first page");
        let reply = ResponseEnvelope::ok(create.request_id, payload)
            .to_msgpack()
            .expect("first reply");
        write_frame(&mut server_io, &reply)
            .await
            .expect("write first reply");

        let fetch_frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("fetch");
        let fetch = TestRequestFrame::from_msgpack(&fetch_frame).expect("fetch envelope");
        assert!(matches!(
            wire_decode::<DbRequest>(&fetch.req).unwrap(),
            DbRequest::FetchNext {
                cursor_id: CursorId(19),
                page_size: Some(2)
            }
        ));
        let refused = DbResponse::Error {
            fault: Box::new(WireFault::code(WireFaultCode::CursorPageTooLarge)),
        };
        let payload = wire_encode(&refused).expect("refusal");
        let reply = ResponseEnvelope::ok(fetch.request_id, payload)
            .to_msgpack()
            .expect("refusal reply");
        write_frame(&mut server_io, &reply)
            .await
            .expect("write refusal");

        let retry_frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("smaller retry");
        let retry = TestRequestFrame::from_msgpack(&retry_frame).expect("retry envelope");
        assert!(matches!(
            wire_decode::<DbRequest>(&retry.req).unwrap(),
            DbRequest::FetchNext {
                cursor_id: CursorId(19),
                page_size: Some(1)
            }
        ));
        let second_page = DbResponse::CursorPage {
            cursor_id: CursorId(19),
            page: Box::new(QueryResult::records_only(vec![QueryRecord::Result(
                DVal::Int(1),
                None,
            )])),
            has_more: true,
        };
        let payload = wire_encode(&second_page).expect("second page");
        let reply = ResponseEnvelope::ok(retry.request_id, payload)
            .to_msgpack()
            .expect("second reply");
        write_frame(&mut server_io, &reply)
            .await
            .expect("write second reply");

        let final_fetch_frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("final fetch");
        let final_fetch =
            TestRequestFrame::from_msgpack(&final_fetch_frame).expect("final fetch envelope");
        assert!(matches!(
            wire_decode::<DbRequest>(&final_fetch.req).unwrap(),
            DbRequest::FetchNext {
                cursor_id: CursorId(19),
                page_size: Some(1)
            }
        ));
        let final_page = DbResponse::CursorPage {
            cursor_id: CursorId(19),
            page: Box::new(QueryResult::records_only(vec![QueryRecord::Result(
                DVal::Int(2),
                None,
            )])),
            has_more: false,
        };
        let payload = wire_encode(&final_page).expect("final page");
        let reply = ResponseEnvelope::ok(final_fetch.request_id, payload)
            .to_msgpack()
            .expect("final reply");
        write_frame(&mut server_io, &reply)
            .await
            .expect("write final reply");
    });

    assert!(matches!(
        stream.next().await,
        Some(Err(ClientError::Db { ref code, .. })) if code == "cursor_page_too_large"
    ));
    assert_eq!(stream.cursor_id(), Some(CursorId(19)));
    stream.set_page_size(NonZeroU32::new(1).expect("nonzero"));
    let first = stream.next().await;
    assert!(matches!(
        first,
        Some(Ok(QueryRecord::Direct(QueryValue::Int(1))))
    ));
    let second = stream.next().await;
    assert!(matches!(
        second,
        Some(Ok(QueryRecord::Direct(QueryValue::Int(2))))
    ));
    assert!(stream.next().await.is_none());
    server.await.expect("server task");
}

/// Red before (#2839): the request left with the page, and the server dropped it.
#[tokio::test]
async fn a_query_with_a_page_of_its_own_is_refused_before_it_is_sent() {
    let (client_io, mut server_io) = tokio::io::duplex(65536);
    let (reader, writer) = tokio::io::split(client_io);
    let client = Client::for_test(reader, writer, crate::client::LifecycleHooks::default());
    let mut stream = client.stream_cursor(
        "db",
        Query::from("items").limit(3).unwrap_build(),
        2,
        vec![shamir_query_types::read::ScopeTable {
            repo: "db".into(),
            incarnation: vec![0u8; 16],
        }],
    );
    let refused = tokio::select! {
        frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT) => {
            panic!("a request left: {frame:?}")
        }
        item = stream.next() => item,
    };
    assert!(
        matches!(&refused, Some(Err(ClientError::NotSent(text)))
            if text == Pagination::REFUSED_ON_A_CURSOR),
        "{refused:?}"
    );
    assert!(stream.next().await.is_none(), "the stream has ended");
    stream.close().await.expect("nothing to close");
}

/// B22: a consumer that stops waiting for `next()` while the opening
/// `CreateCursor` is still in flight leaves the reply unconsumed; the server
/// has ALREADY registered the cursor, so `close()` must await that very
/// reply and send `CancelCursor` — not return `Ok(())` id-less. The first
/// reply is gated on the consumer's poll future actually being dropped
/// (oneshot), and the emulated server runs CONCURRENTLY with `close()` via
/// `tokio::join!` — on the old code the server future stayed unpolled while
/// `close()` awaited the `CursorClosed` reply, deadlocking the test.
#[tokio::test]
async fn close_awaits_an_in_flight_create_and_cancels_the_cursor() {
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
    let (next_dropped_tx, next_dropped_rx) = tokio::sync::oneshot::channel::<()>();
    let (close_done_tx, close_done_rx) = tokio::sync::oneshot::channel::<()>();
    let server = async {
        let frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("create");
        let req = TestRequestFrame::from_msgpack(&frame).expect("envelope");
        assert!(matches!(
            wire_decode::<DbRequest>(&req.req).unwrap(),
            DbRequest::CreateCursor { .. }
        ));
        // Release the create reply only once nothing polls the stream
        // anymore, so `close()` — not a dropped `next()` — must consume it.
        next_dropped_rx.await.expect("next dropped signal");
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
        let frame = tokio::select! {
            frame = read_frame(&mut server_io, MAX_FRAME_SIZE_DEFAULT) => {
                frame.expect("cancel")
            }
            _ = close_done_rx => {
                panic!("close() returned Ok without sending CancelCursor")
            }
        };
        let envelope = TestRequestFrame::from_msgpack(&frame).expect("cancel envelope");
        assert!(matches!(
            wire_decode::<DbRequest>(&envelope.req).unwrap(),
            DbRequest::CancelCursor {
                cursor_id: CursorId(19)
            }
        ));
        let closed = DbResponse::CursorClosed {
            cursor_id: CursorId(19),
        };
        let payload = wire_encode(&closed).expect("closed");
        let reply = ResponseEnvelope::ok(envelope.request_id, payload)
            .to_msgpack()
            .expect("response");
        write_frame(&mut server_io, &reply).await.expect("write");
    };
    tokio::pin!(server);
    // The consumer waits for the first record in a select with nothing
    // else; the reply is withheld, so the poll future (and with it the
    // only poller of the stream) is dropped by scope end.
    {
        let next = stream.next();
        tokio::pin!(next);
        assert!(futures::poll!(next.as_mut()).is_pending());
    }
    let _ = next_dropped_tx.send(());
    // Drive the server and `close()` concurrently: the cancel reply can
    // only arrive while the server future is being polled. The done
    // signal is raised inside the close future BEFORE it returns, so a
    // close that never sent `CancelCursor` is caught by the select.
    let (result, ()) = tokio::join!(
        async {
            let result = stream.close().await;
            let _ = close_done_tx.send(());
            result
        },
        server
    );
    assert!(
        matches!(result, Ok(())),
        "close after an in-flight create must cancel, got {result:?}"
    );
}

/// The neighbouring path must not change: a stream polled NEVER has sent
/// nothing, so `close()` stays a no-op that returns `Ok(())` without any
/// network call (no reply would ever come to unblock one).
#[tokio::test]
async fn close_before_the_first_poll_makes_no_network_call() {
    let (client_io, _server_io) = tokio::io::duplex(65536);
    let (reader, writer) = tokio::io::split(client_io);
    let client = Client::for_test(reader, writer, crate::client::LifecycleHooks::default());
    let stream = client.stream_cursor(
        "db",
        Query::from("items").unwrap_build(),
        2,
        vec![shamir_query_types::read::ScopeTable {
            repo: "db".into(),
            incarnation: vec![0u8; 16],
        }],
    );
    assert_eq!(stream.cursor_id(), None);
    let result = stream.close().await;
    assert!(matches!(result, Ok(())), "no-op close must stay Ok");
    // Nothing was sent: the server side reads nothing (a read would hang),
    // which is why the assertion above completing at all proves the no-op.
    drop(_server_io);
}

/// B22, round 2: once `next()` has surfaced the opening failure (here the
/// opening `CreateCursor` is sent whole but never answered, so the request
/// budget expires at `request_timeout`), the server may still hold a cursor
/// this client never learned the id of — so `close()` must re-report the
/// same typed timeout instead of returning `Ok(())`. On the old code it
/// returned `Ok(())`: the failure consumed the opening future and the id
/// cell was never filled, which looked like "nothing to cancel".
/// `CreateCursor` is an open request with server-side state, so its lost
/// outcome is `Unknown` — reported with the FULL configured budget.
/// `start_paused` drives the 30s budget instantly; no wall-clock sleep
/// anywhere.
#[tokio::test(start_paused = true)]
async fn close_after_a_failed_opening_reports_the_unknown_outcome() {
    let (client_io, server_io) = tokio::io::duplex(65536);
    // The peer never reads, but the 64 KiB duplex buffer swallows the whole
    // opening frame — the send SUCCEEDS and only the reply wait times out.
    // Holding the server half open (unread) keeps the connection alive.
    let (_srv_r, _srv_w) = tokio::io::split(server_io);
    let (reader, writer) = tokio::io::split(client_io);
    let client = Client::for_test_with_timeout(
        reader,
        writer,
        crate::client::LifecycleHooks::default(),
        Some(Duration::from_secs(30)),
    );
    let mut stream = client.stream_cursor(
        "db",
        Query::from("items").unwrap_build(),
        2,
        vec![shamir_query_types::read::ScopeTable {
            repo: "db".into(),
            incarnation: vec![0u8; 16],
        }],
    );
    match stream.next().await {
        Some(Err(ClientError::RequestTimeout(duration, crate::LostOutcome::Unknown))) => {
            assert_eq!(duration, Duration::from_secs(30));
        }
        other => panic!("expected the opening timeout, got {other:?}"),
    }
    let result = stream.close().await;
    assert!(
        matches!(
            result,
            Err(ClientError::RequestTimeout(
                duration,
                crate::LostOutcome::Unknown
            )) if duration == Duration::from_secs(30)
        ),
        "close after a failed opening must re-report the same typed timeout, got {result:?}"
    );
}

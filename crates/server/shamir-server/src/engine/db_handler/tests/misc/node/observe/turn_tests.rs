//! What a read waits for: one of the few places, for a bounded time, and never
//! the budget of the replies. Who waits is visible, can be cancelled, and gives
//! up its claim when the client goes away.

use std::fs;
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;

use shamir_connect::server::session::SessionStore;
use shamir_query_builder::wire::admin::{cancel_request, list_activity, read_log, server_metrics};
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityRow, ActivityScope, CancelOutcome, ListActivityReq, RequestExecId,
};
use shamir_query_types::admin::observe::{LogSource, ReadLogReq, ServerMetricsReq};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_server_security::ops::{LogLevel, LogRing};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{pause, resume, Instant};

use super::support::{
    alone, ask, execute, handler, log, log_file, messages, refusal, refused, session,
};
use crate::byte_budget::ByteBudget;
use crate::db_handler::config::QueryLimitsCap;
use crate::db_handler::{ServerReads, ShamirDbHandler};
use crate::observability::{spawn_metrics_only, ActivityMetricsSnapshot, ObservabilityState};

/// Reads of one kind that run at once.
const PLACES: u32 = 4;

fn take(places: &Arc<Semaphore>, number: u32) -> OwnedSemaphorePermit {
    Arc::clone(places)
        .try_acquire_many_owned(number)
        .expect("the places are free")
}

/// A handler whose places for the ring are all taken by the returned permit.
async fn crowded() -> (ShamirDbHandler, Arc<Semaphore>, OwnedSemaphorePermit) {
    let reads = ServerReads::default();
    let places = Arc::clone(&reads.memory_places);
    let taken = take(&places, PLACES);
    (handler(reads).await, places, taken)
}

fn of_the_file() -> BatchOp {
    read_log(ReadLogReq {
        source: Some(LogSource::File),
        ..ReadLogReq::default()
    })
}

/// Run `read` until it waits.
async fn wait_in<F: Future>(read: &mut Pin<Box<F>>) {
    let waits = poll_fn(|context| Poll::Ready(read.as_mut().poll(context).is_pending())).await;
    assert!(waits, "a read without a place must wait");
}

fn log_read(handler: &ShamirDbHandler) -> Pin<Box<impl Future<Output = DbResponse> + '_>> {
    Box::pin(ask(handler, read_log(ReadLogReq::default())))
}

async fn waiting_reads(handler: &ShamirDbHandler) -> Vec<RequestExecId> {
    let request = ListActivityReq {
        scope: ActivityScope::All,
        kind: ActivityKind::Requests,
        limit: None,
        continuation: None,
    };
    let DbResponse::ActivityPage { page } = ask(handler, list_activity(request)).await else {
        panic!("the activity was expected");
    };
    page.rows
        .into_iter()
        .filter_map(|row| match row {
            ActivityRow::Request {
                request_exec_id,
                op_kind,
                ..
            } if op_kind == "admin:read_log" => Some(request_exec_id),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_read_waits_for_a_place_and_then_answers() {
    let (handler, places, taken) = crowded().await;
    let all = taken.num_permits();
    let mut read = log_read(&handler);
    wait_in(&mut read).await;
    drop(taken);
    assert!(matches!(read.await, DbResponse::ReadLog(_)));
    assert_eq!(places.available_permits(), all, "the place is free again");
}

#[tokio::test]
async fn a_waiting_read_is_visible_and_can_be_cancelled() {
    let (handler, _places, _taken) = crowded().await;
    let mut read = log_read(&handler);
    wait_in(&mut read).await;
    let waiting = waiting_reads(&handler).await;
    let [id] = waiting.as_slice() else {
        panic!("one read waits, not {waiting:?}");
    };
    let reply = ask(&handler, cancel_request(*id)).await;
    assert!(
        matches!(
            reply,
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::Cancelled
            }
        ),
        "{reply:?}"
    );
    // Every place is still taken: the cancellation alone has ended it.
    let DbResponse::Error { fault } = read.await else {
        panic!("the read was cancelled");
    };
    assert_eq!(fault.code, WireFaultCode::Cancelled);
    assert!(waiting_reads(&handler).await.is_empty());
}

#[tokio::test]
async fn a_client_that_goes_away_leaves_no_claim() {
    let (handler, places, taken) = crowded().await;
    let all = taken.num_permits();
    let mut read = log_read(&handler);
    wait_in(&mut read).await;
    drop(read);
    assert!(waiting_reads(&handler).await.is_empty());
    drop(taken);
    assert_eq!(places.available_permits(), all);
    assert!(matches!(log_read(&handler).await, DbResponse::ReadLog(_)));
}

/// The fourth read of a kind still has a place, the fifth one waits.
#[tokio::test]
async fn four_reads_of_one_kind_run_at_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, "2026-01-01T00:00:00Z  INFO api: first\n").expect("history");
    let reads = ServerReads {
        log_file: Some(log_file(&path)),
        ..ServerReads::default()
    };
    let kinds = [
        (
            Arc::clone(&reads.memory_places),
            read_log(ReadLogReq::default()),
        ),
        (Arc::clone(&reads.file_places), of_the_file()),
    ];
    let handler = handler(reads).await;
    for (places, read) in kinds {
        let three = take(&places, PLACES - 1);
        let fourth = ask(&handler, read.clone()).await;
        assert!(matches!(fourth, DbResponse::ReadLog(_)), "{fourth:?}");
        let last = take(&places, 1);
        let mut fifth = Box::pin(ask(&handler, read));
        wait_in(&mut fifth).await;
        drop(last);
        assert!(matches!(fifth.await, DbResponse::ReadLog(_)));
        drop(three);
    }
}

/// A disk that hangs keeps the places of its readers. What the server has in
/// memory can still be asked.
#[tokio::test]
async fn reads_of_files_take_no_place_from_the_ring_and_the_metrics() {
    let state = ObservabilityState::new();
    let owner = spawn_metrics_only(Arc::clone(&state), None, None).expect("the collection");
    let reads = ServerReads {
        metrics: Some(state),
        ..ServerReads::default()
    };
    let _taken = take(&reads.file_places, PLACES);
    let handler = handler(reads).await;
    let lines = ask(&handler, read_log(ReadLogReq::default())).await;
    assert!(matches!(lines, DbResponse::ReadLog(_)), "{lines:?}");
    let samples = ask(&handler, server_metrics(ServerMetricsReq::default())).await;
    assert!(
        matches!(samples, DbResponse::ServerMetrics(_)),
        "{samples:?}"
    );
    assert!(owner.shutdown().await);
}

/// The paused clock jumps to the end of the wait as soon as nothing else runs.
#[tokio::test]
async fn the_wait_for_a_place_ends_with_server_busy() {
    let (handler, _places, _taken) = crowded().await;
    pause();
    let began = Instant::now();
    let code = refusal(&handler, read_log(ReadLogReq::default())).await;
    assert_eq!(code, WireFaultCode::ServerBusy);
    assert_eq!(began.elapsed().as_secs(), 30);
}

/// The wait counts, too: neither the request nor the server allows more.
#[tokio::test]
async fn the_time_limit_of_a_request_includes_its_wait() {
    for (asked, allowed) in [(2, u64::MAX), (20, 2)] {
        let (handler, _places, _taken) = crowded().await;
        let handler = handler.with_query_limits(QueryLimitsCap {
            max_execution_time_secs: allowed,
            ..QueryLimitsCap::UNLIMITED
        });
        let mut batch = alone(read_log(ReadLogReq::default()));
        batch.limits.max_execution_time_secs = asked;
        pause();
        let began = Instant::now();
        let code = refused(&handler, &session(true), &execute(batch)).await;
        assert_eq!(code, WireFaultCode::Timeout);
        assert_eq!(began.elapsed().as_secs(), 2);
        resume();
    }
}

#[tokio::test]
async fn a_session_that_ended_during_the_wait_gets_no_metrics() {
    let scrapes = Arc::new(AtomicUsize::new(0));
    let state = ObservabilityState::new();
    let counted = Arc::clone(&scrapes);
    state.set_activity_source(Arc::new(move || {
        counted.fetch_add(1, Ordering::Relaxed);
        ActivityMetricsSnapshot::default()
    }));
    let owner = spawn_metrics_only(Arc::clone(&state), None, None).expect("the collection");
    let reads = ServerReads {
        metrics: Some(state),
        ..ServerReads::default()
    };
    let taken = take(&reads.memory_places, PLACES);
    let sessions = Arc::new(SessionStore::new());
    let operator = sessions.insert([0xB7; 32], session(true));
    let handler = handler(reads)
        .await
        .with_session_store(Arc::clone(&sessions));
    let request = execute(alone(server_metrics(ServerMetricsReq::default())));
    let mut read = Box::pin(refused(&handler, &operator, &request));
    wait_in(&mut read).await;
    assert!(sessions.remove(&[0xB7; 32]).is_some());
    drop(taken);
    assert_eq!(read.await, WireFaultCode::Cancelled);
    assert_eq!(scrapes.load(Ordering::Relaxed), 0, "nothing was collected");
    assert!(owner.shutdown().await);
}

/// Large replies of others hold the budget. A read of the server itself does
/// not wait for them: its page takes what is free, down to one line.
#[tokio::test]
async fn a_page_takes_what_is_free_of_the_budget_of_the_replies() {
    const CAP: usize = 1024 * 1024;
    let ring = Arc::new(LogRing::new(64));
    for number in 0..64 {
        ring.push(number, LogLevel::Info, "node", &"x".repeat(1000));
    }
    let reads = ServerReads {
        ring,
        ..ServerReads::default()
    };
    let budget = ByteBudget::new(Some(CAP));
    let handler = handler(reads).await.with_byte_budget(budget.clone());
    let request = || ReadLogReq {
        limit: Some(64),
        ..ReadLogReq::default()
    };
    let whole = log(&handler, request()).await;
    assert_eq!((whole.records.len(), whole.truncated), (64, false));

    pause();
    let began = Instant::now();
    let _others = budget.acquire(CAP - 10_000).await;
    let short = log(&handler, request()).await;
    assert_eq!(messages(&short), vec!["x".repeat(1000); 8]);
    assert!(short.truncated);
    let _more = budget.acquire(10_000).await;
    let code = refusal(&handler, read_log(request())).await;
    assert_eq!(code, WireFaultCode::ServerBusy);
    assert!(began.elapsed().is_zero(), "nobody waited");
}

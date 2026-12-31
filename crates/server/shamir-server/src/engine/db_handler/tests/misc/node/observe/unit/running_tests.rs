//! A read whose request is cancelled or runs out of time, or whose server
//! stops, while it works.

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::sync::{mpsc, Arc};
use std::task::Poll;
use std::time::Duration;

use shamir_db::ShamirDb;
use shamir_query_types::admin::observe::ReadLogReply;
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_tx::CancelHandle;
use tokio::sync::oneshot;
use tokio::time::{timeout, Instant};

use super::{Answer, Deadline};
use crate::db_handler::ShamirDbHandler;

/// Ends a test that would hang; no expectation depends on it.
const HANG_GUARD: Duration = Duration::from_secs(60);

async fn handler() -> ShamirDbHandler {
    let db = ShamirDb::init_memory()
        .await
        .expect("an in-memory database");
    ShamirDbHandler::new(Arc::new(db))
}

/// The test's side of a read that works until `end` says so or is gone.
struct Held {
    running: oneshot::Receiver<()>,
    end: mpsc::Sender<()>,
}

fn held() -> (Held, impl FnOnce() -> Answer + Send + 'static) {
    let (started, running) = oneshot::channel();
    let (end, ended) = mpsc::channel();
    let read = move || {
        let _ = started.send(());
        let _ = ended.recv();
        empty()
    };
    (Held { running, end }, read)
}

fn no_deadline() -> Deadline {
    Deadline::of(u64::MAX)
}

fn empty() -> Answer {
    Ok(DbResponse::ReadLog(ReadLogReply::default()))
}

fn code(answer: Answer) -> WireFaultCode {
    match answer.map_err(|refusal| *refusal) {
        Err(DbResponse::Error { fault }) => fault.code,
        other => panic!("a refusal was expected, not {other:?}"),
    }
}

/// The client is answered at once. The read cannot be stopped, so it keeps its
/// place, and shutdown still waits for it.
#[tokio::test]
async fn a_cancelled_request_is_answered_while_its_read_works() {
    let handler = handler().await;
    let places = Arc::clone(&handler.server_reads.file_places);
    let all = places.available_permits();
    let cancel = Arc::new(CancelHandle::default());
    let (Held { running, end }, read) = held();
    let cancelling = async {
        running.await.expect("the read works");
        cancel.try_cancel().expect("a running request");
    };
    let read = handler.in_turn_off_worker(&places, &cancel, no_deadline(), read);
    let (answer, ()) = tokio::join!(read, cancelling);
    assert_eq!(code(answer), WireFaultCode::Cancelled);
    assert_eq!(places.available_permits(), all - 1);
    assert_eq!(handler.background_jobs.live(), 1);

    end.send(()).expect("the read works");
    let settled = handler.background_jobs.settle(Instant::now() + HANG_GUARD);
    settled.await.expect("the read has ended");
    assert_eq!(places.available_permits(), all);
}

/// The client learns in time that it takes too long. The read is told to stop
/// and gives its place back when it does. This runs on the real clock: a paused
/// one stands still as long as a blocking task runs, here the read itself.
#[tokio::test]
async fn a_read_past_its_time_is_refused_and_keeps_its_place() {
    let handler = handler().await;
    let places = Arc::clone(&handler.server_reads.file_places);
    let all = places.available_permits();
    let cancel = Arc::new(CancelHandle::default());
    let (Held { running, end }, read) = held();
    // Its time is over as soon as it has begun.
    let deadline = Deadline {
        at: Some(Instant::now()),
        budget_secs: 5,
    };
    let read = handler.in_turn_off_worker(&places, &cancel, deadline, read);
    let answer = timeout(HANG_GUARD, read).await;
    let answer = answer.expect("the deadline ends the wait for the read");
    assert_eq!(code(answer), WireFaultCode::Timeout);
    running.await.expect("the read works");
    assert!(cancel.is_abandoned() && !cancel.is_cancelled());
    assert_eq!(places.available_permits(), all - 1);

    end.send(()).expect("the read works");
    let settled = handler.background_jobs.settle(Instant::now() + HANG_GUARD);
    settled.await.expect("the read has ended");
    assert_eq!(places.available_permits(), all);
}

#[tokio::test]
async fn shutdown_waits_for_a_running_read_and_admits_no_other() {
    let handler = handler().await;
    let places = Arc::clone(&handler.server_reads.file_places);
    let (Held { running, end }, read) = held();
    let stopping = async {
        running.await.expect("the read works");
        handler.background_jobs.close();
        let settled = handler.background_jobs.settle(Instant::now() + HANG_GUARD);
        let mut settled = pin!(settled);
        let waits = poll_fn(|context| Poll::Ready(settled.as_mut().poll(context).is_pending()));
        assert!(waits.await, "the read works");

        let cancel = Arc::new(CancelHandle::default());
        let late = handler.in_turn_off_worker(&places, &cancel, no_deadline(), empty);
        assert_eq!(code(late.await), WireFaultCode::ServerBusy);
        end.send(()).expect("the read works");
        settled.await.expect("the read has ended");
    };
    let cancel = Arc::new(CancelHandle::default());
    let read = handler.in_turn_off_worker(&places, &cancel, no_deadline(), read);
    let (answer, ()) = tokio::join!(read, stopping);
    assert!(matches!(answer, Ok(DbResponse::ReadLog(_))), "{answer:?}");
}

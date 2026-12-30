//! The few places of the running reads: who waits for one is visible, can be
//! cancelled, and gives up its claim when the client goes away.

use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;

use shamir_query_builder::wire::admin::{cancel_request, list_activity, read_log};
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityRow, ActivityScope, CancelOutcome, ListActivityReq, RequestExecId,
};
use shamir_query_types::admin::observe::ReadLogReq;
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::support::{ask, handler};
use crate::db_handler::{ServerReads, ShamirDbHandler};

/// A handler whose places are all taken by the returned permit.
async fn crowded() -> (ShamirDbHandler, Arc<Semaphore>, OwnedSemaphorePermit) {
    let reads = ServerReads::default();
    let places = Arc::clone(&reads.places);
    let all = u32::try_from(places.available_permits()).expect("a few places");
    let taken = Arc::clone(&places)
        .try_acquire_many_owned(all)
        .expect("every place is free");
    (handler(reads).await, places, taken)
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

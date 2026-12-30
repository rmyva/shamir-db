//! The common path of the three reads: arguments, a place among the running
//! reads, cancellation and the size of the reply.

use std::future::{pending, Future};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use shamir_connect::server::session::Session;
use shamir_query_types::admin::observe::{
    ReadAuditReq, ReadLogReq, ServerMetricsReq, MAX_FILTER_BYTES,
};
use shamir_query_types::batch::{BatchError, BatchOp, BatchRequest};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::DbResponse;
use shamir_server_security::background::JobKind;
use shamir_tx::CancelHandle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{sleep_until, timeout, Instant};

use crate::byte_budget::RESPONSE_BUDGET_WAIT;
use crate::db_handler::activity::{server_busy_response, InFlightRequest};
use crate::db_handler::cursor_handlers::error_response;
use crate::db_handler::{db_error_response, DisconnectCancel, ShamirDbHandler};

/// Bytes of the reply around its body: a map of one entry with its number.
const ENVELOPE_BYTES: usize = 8;

/// How long a read waits for a place: a source that hangs keeps those of its
/// readers, and the others are told.
const PLACE_WAIT: Duration = RESPONSE_BUDGET_WAIT;

/// One of the three operations.
pub(in crate::engine::db_handler) enum ServerRead<'a> {
    Log(&'a ReadLogReq),
    Audit(&'a ReadAuditReq),
    Metrics(&'a ServerMetricsReq),
}

/// The operation of a batch that reads the server itself; `None` for any other
/// batch. The caller has checked that such an operation stands alone.
pub(in crate::engine::db_handler) fn server_read(batch: &BatchRequest) -> Option<ServerRead<'_>> {
    match &batch.queries.values().next()?.op {
        BatchOp::ReadLog(request) => Some(ServerRead::Log(request)),
        BatchOp::ReadAudit(request) => Some(ServerRead::Audit(request)),
        BatchOp::ServerMetrics(request) => Some(ServerRead::Metrics(request)),
        _ => None,
    }
}

impl ShamirDbHandler {
    /// Answer `read` of a superuser; the caller has checked the rights.
    ///
    /// cancel-safe: yes, a read that has begun ends by itself soon after.
    pub(in crate::engine::db_handler) async fn read_server(
        &self,
        session: &Session,
        batch: &BatchRequest,
        read: ServerRead<'_>,
        in_flight: &InFlightRequest,
    ) -> DbResponse {
        let limits = batch.limits.clamped_to(&self.execution_policy().caps);
        let room = Room {
            cap: self.batch_reply_caps(batch).0,
            cancel: Arc::clone(in_flight.cancel_handle()),
            deadline: Deadline::of(limits.max_execution_time_secs),
        };
        let answer = match read {
            ServerRead::Log(request) => self.read_log(request, room).await,
            ServerRead::Audit(request) => self.read_audit(session, request, room).await,
            ServerRead::Metrics(request) => self.read_metrics(request, room).await,
        };
        if in_flight.finish() {
            answer.unwrap_or_else(|refusal| *refusal)
        } else {
            *cancelled()
        }
    }

    /// Run `read` when one of the few `places` is free, until it ends, the
    /// request is cancelled or its time is over. `read` keeps the place as long
    /// as it works, also when nobody waits for it any more.
    pub(super) async fn in_turn<F>(
        &self,
        places: &Arc<Semaphore>,
        cancel: &Arc<CancelHandle>,
        deadline: Deadline,
        read: impl FnOnce(OwnedSemaphorePermit) -> F,
    ) -> Answer
    where
        F: Future<Output = Answer>,
    {
        let place = timeout(PLACE_WAIT, Arc::clone(places).acquire_owned());
        let answer = async {
            match place.await {
                // The session may have ended during the wait.
                Ok(Ok(_)) if cancel.is_abandoned() => Err(cancelled()),
                Ok(Ok(place)) => read(place).await,
                _ => Err(Box::new(server_busy_response())),
            }
        };
        // A client that goes away ends the read, too.
        let gone = DisconnectCancel::new(Arc::clone(cancel));
        let answer = tokio::select! {
            biased;
            () = cancel.wait_cancelled() => Err(cancelled()),
            answer = answer => answer,
            () = deadline.passed() => {
                // The read stops as soon as it looks.
                cancel.abandon();
                Err(deadline.refusal())
            }
        };
        gone.disarm();
        answer
    }

    /// [`Self::in_turn`] on the blocking pool. Shutdown waits for `read`, which
    /// may hold the audit log open.
    pub(super) async fn in_turn_off_worker(
        &self,
        places: &Arc<Semaphore>,
        cancel: &Arc<CancelHandle>,
        deadline: Deadline,
        read: impl FnOnce() -> Answer + Send + 'static,
    ) -> Answer {
        self.in_turn(places, cancel, deadline, |place| async move {
            let Some(job) = self.background_jobs.try_start(JobKind::ServerRead) else {
                return Err(Box::new(server_busy_response()));
            };
            let read = job.cover_blocking(move || {
                let _place = place;
                read()
            });
            tokio::task::spawn_blocking(read)
                .await
                .unwrap_or_else(|_| Err(failed("the read has panicked")))
        })
        .await
    }
}

/// When the client has to have its answer: `max_execution_time_secs` of the
/// request, not more than the server allows. A read cannot be interrupted, so
/// only the waiting for it ends.
#[derive(Clone, Copy)]
pub(super) struct Deadline {
    /// `None` is further away than the clock can tell.
    at: Option<Instant>,
    budget_secs: u64,
}

impl Deadline {
    /// 0 counts as one second, as in the engine.
    pub(super) fn of(budget_secs: u64) -> Self {
        let budget = Duration::from_secs(budget_secs.max(1));
        Self {
            at: Instant::now().checked_add(budget),
            budget_secs,
        }
    }

    async fn passed(self) {
        match self.at {
            Some(at) => sleep_until(at).await,
            None => pending().await,
        }
    }

    fn refusal(self) -> Box<DbResponse> {
        Box::new(error_response(&BatchError::ExecutionTimedOut {
            budget_secs: self.budget_secs,
        }))
    }
}

/// The reply, or the refusal in its place.
pub(super) type Answer = Result<DbResponse, Box<DbResponse>>;

fn cancelled() -> Box<DbResponse> {
    Box::new(error_response(&BatchError::Cancelled))
}

/// `why` names what is wrong and repeats nothing of the request.
pub(super) fn invalid(why: &str) -> Box<DbResponse> {
    Box::new(db_error_response("invalid_request", why))
}

/// The continuation was right once, but what it goes on with is gone: the client
/// starts again without it.
pub(super) fn expired(why: &str) -> Box<DbResponse> {
    Box::new(db_error_response("cursor_expired", why))
}

/// `why` goes to the log of the server only.
pub(super) fn failed(why: impl std::fmt::Display) -> Box<DbResponse> {
    Box::new(db_error_response("internal_error", why))
}

/// How many entries the reply may have.
pub(super) fn limit(asked: Option<u32>, default: u32, max: u32) -> Result<usize, Box<DbResponse>> {
    match asked {
        Some(0) => Err(invalid("a limit of 0 asks for nothing")),
        asked => Ok(asked.unwrap_or(default).min(max) as usize),
    }
}

pub(super) fn check_filters<const N: usize>(
    texts: [&Option<String>; N],
) -> Result<(), Box<DbResponse>> {
    let too_long = |text: &&Option<String>| {
        text.as_ref()
            .is_some_and(|text| text.len() > MAX_FILTER_BYTES)
    };
    if texts.iter().any(too_long) {
        return Err(invalid("a text filter is too long"));
    }
    Ok(())
}

/// A reply that is mostly a list of records.
pub(super) trait Page: Serialize {
    type Record: Serialize;

    fn records(&mut self) -> &mut Vec<Self::Record>;

    /// The only record has no room even alone, by `over` bytes: shorten it, or
    /// leave it out and count it.
    fn squeeze(&mut self, over: usize);
}

/// How large the reply may become, and how long anybody waits for it. The
/// budget of the server for all replies is not waited for: a page takes what is
/// free of it.
pub(super) struct Room {
    pub(super) cap: usize,
    pub(super) cancel: Arc<CancelHandle>,
    pub(super) deadline: Deadline,
}

impl Room {
    /// Read with fewer and fewer records until the page has room. The server
    /// keeps nothing between two reads, so a page is cut by reading it again:
    /// its continuation belongs to its last record. A record without room even
    /// alone does not stop the reading, see [`Page::squeeze`].
    pub(super) fn fit<P: Page>(
        &self,
        mut limit: usize,
        mut read: impl FnMut(usize) -> Result<P, Box<DbResponse>>,
    ) -> Result<P, Box<DbResponse>> {
        loop {
            if self.cancel.is_cancelled() || self.cancel.is_abandoned() {
                return Err(cancelled());
            }
            let mut page = read(limit)?;
            let mut bytes = reply_len(&page);
            let records = page.records();
            let kept = self.keep(bytes, records);
            if kept < records.len() {
                if records.len() > 1 {
                    limit = kept.max(1);
                    continue;
                }
                page.squeeze(bytes.saturating_sub(self.cap));
                bytes = reply_len(&page);
            }
            self.reserve(bytes)?;
            return Ok(page);
        }
    }

    /// The bytes of the finished reply, from the budget of the server. Even
    /// those of the smallest page may not be free.
    pub(super) fn reserve(&self, bytes: usize) -> Result<(), Box<DbResponse>> {
        if self.cancel.cover_result_bytes(bytes as u64) {
            Ok(())
        } else {
            Err(Box::new(server_busy_response()))
        }
    }

    /// How many of the first `records` a reply of `bytes` has room for. The cap
    /// of the reply is strict. The budget of the server only makes a page
    /// shorter, down to one record; [`Self::reserve`] refuses that one.
    pub(super) fn keep<T: Serialize>(&self, mut bytes: usize, records: &[T]) -> usize {
        let mut kept = records.len();
        while kept > 0 && bytes > self.cap {
            kept -= 1;
            bytes = bytes.saturating_sub(encoded_len(&records[kept]));
        }
        while kept > 1 && !self.cancel.cover_result_bytes(bytes as u64) {
            let half = kept / 2;
            let dropped: usize = records[half..kept].iter().map(encoded_len).sum();
            bytes = bytes.saturating_sub(dropped);
            kept = half;
        }
        kept
    }
}

/// Bytes of the reply that has `body`.
pub(super) fn reply_len(body: &impl Serialize) -> usize {
    encoded_len(body) + ENVELOPE_BYTES
}

/// A value that does not encode is refused where the reply is written.
fn encoded_len(value: &(impl Serialize + ?Sized)) -> usize {
    wire_encode(value).map_or(0, |bytes| bytes.len())
}

#[cfg(test)]
#[path = "../../../../tests/misc/node/observe/unit/room_tests.rs"]
mod room_tests;

#[cfg(test)]
#[path = "../../../../tests/misc/node/observe/unit/running_tests.rs"]
mod running_tests;

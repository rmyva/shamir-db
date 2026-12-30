//! One request from its text to its reply.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_query_named::{
    parse_with_draft, render, wanted_ids, NamedErrorKind, NamedRequest, Names, ReplyPlan,
};
use shamir_query_types::batch::TransactionAbortReason;
use shamir_query_types::wire::preflight::{decode_db_request, decode_db_response, encode_reply};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};
use shamir_transport_jack::{JackDispatchError, JackReply};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::super::identity::{AdmittedRequest, DirectoryKeys, KeySessions};
use super::super::listener::JackServices;
use super::super::observe::{Opened, RequestOutcome, RequestRecord};
use super::super::reply::{outcome_of_reply, Outcome, Refusal};
use super::confirm::confirm;
use super::dictionaries::Dictionaries;
use super::kinds::{excluded, may_change, operation};
use super::off_worker::off_worker;
use crate::byte_budget::{run_with_handoff, ByteBudgetGuard};
use crate::db_handler::subscribe_handler::with_projected_reply_slot;

/// Numeric replies up to this size are read for what the listener has to know:
/// refusals, and what `tx_begin` opened. A refusal is never larger.
const SMALL_REPLY_BYTES: usize = 16 * 1024;

type Answer = Result<JackReply, JackDispatchError>;

/// Bounds the listener sets for each request.
#[derive(Debug, Clone, Copy)]
pub(in crate::engine::server::jack) struct FlowLimits {
    /// Bytes of a named reply.
    pub(in crate::engine::server::jack) reply_bytes: usize,
    /// Operations of one batch, by the settings of the server.
    pub(in crate::engine::server::jack) batch_operations: usize,
}

/// Runs the requests of one listener.
pub(in crate::engine::server::jack) struct RequestFlow {
    services: JackServices,
    keys: Arc<DirectoryKeys>,
    sessions: Arc<KeySessions>,
    limits: FlowLimits,
    next_request_id: AtomicU32,
}

/// The numeric reply of the handler; its bytes are charged to the session until
/// the named reply is made.
struct Numeric {
    bytes: Vec<u8>,
    _budget: Option<ByteBudgetGuard>,
}

/// By what a reply is named: the plan of the request, or that of the cursor a
/// page belongs to, and the database of its repositories.
struct ReplyNames {
    plan: ReplyPlan,
    db: Option<String>,
}

impl RequestFlow {
    pub(in crate::engine::server::jack) fn new(
        services: JackServices,
        keys: Arc<DirectoryKeys>,
        sessions: Arc<KeySessions>,
        limits: FlowLimits,
    ) -> Self {
        Self {
            services,
            keys,
            sessions,
            limits,
            next_request_id: AtomicU32::new(1),
        }
    }

    /// Run one request to its end. `caller` is cancelled when nobody waits for
    /// the answer any longer: then the request ends as at the end of a stream
    /// connection, a write that has begun is asked to stop and finishes on the
    /// task the handler gave it.
    pub(in crate::engine::server::jack) async fn run(
        self: Arc<Self>,
        key_id: String,
        arguments: Vec<u8>,
        caller: CancellationToken,
        to_caller: oneshot::Sender<Answer>,
    ) {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let mut record = RequestRecord::new(Arc::clone(&self.services.audit), request_id);
        let answer = tokio::select! {
            biased;
            answer = Box::pin(self.answer(&key_id, &arguments, &mut record)) => answer,
            () = caller.cancelled() => return,
        };
        if to_caller.send(answer).is_err() {
            if let Some((opened, sid)) = record.undelivered() {
                self.give_back(opened, &sid);
            }
        }
    }

    /// End what a caller without a reply cannot use: it would stay open, and a
    /// transaction would keep the session from beginning another.
    fn give_back(&self, opened: Opened, sid: &[u8; 32]) {
        match opened {
            Opened::Transaction => {
                drop(self.services.handler.tx_registry().remove_for_session(sid));
            }
            Opened::Cursor(id) => drop(self.services.handler.cursor_registry().remove(id)),
        }
    }

    async fn answer(&self, key_id: &str, arguments: &[u8], record: &mut RequestRecord) -> Answer {
        // The key may have been revoked since the transport looked it up.
        let Some(holder) = self.keys.holder(key_id) else {
            record.ended(RequestOutcome::NotRun);
            return Err(JackDispatchError::Forbidden);
        };
        let served = match self.sessions.admit(key_id, &holder) {
            Ok(admitted) => {
                record.called_by(&admitted);
                self.serve(&admitted, arguments, record).await
            }
            Err(refusal) => Err(refusal.into()),
        };
        let json = served.unwrap_or_else(|refusal: Refusal| {
            record.ended(if refusal.has_run() {
                RequestOutcome::NotShown
            } else {
                RequestOutcome::NotRun
            });
            refusal.into_json(record.request_id())
        });
        Ok(JackReply { json })
    }

    async fn serve(
        &self,
        admitted: &AdmittedRequest,
        arguments: &[u8],
        record: &mut RequestRecord,
    ) -> Result<Vec<u8>, Refusal> {
        let parsed = off_worker(arguments.len(), || parse_with_draft(arguments));
        let (named, mut draft) = parsed.map_err(|error| Refusal::of_text(&error))?;
        record.asks_for(operation(&draft), may_change(&draft));
        if let Some(way_out) = excluded(&draft) {
            return Err(Refusal::not_run(
                WireFaultCode::UnsupportedOperation,
                way_out,
            ));
        }
        let key = admitted.session().hmac_key();
        confirm(&mut draft, &key)?;

        let mut repeated = false;
        loop {
            let names = match self.names(admitted, &named, &draft, record).await? {
                Prepared::Names(names) => names,
                Prepared::Refused(reply) => {
                    record.ended(RequestOutcome::Refused);
                    let plan = named.reply_plan(&Names::new());
                    let names = ReplyNames {
                        plan,
                        db: named.db().map(str::to_owned),
                    };
                    return self.name(admitted, &names, &reply).await;
                }
            };
            let encoded = off_worker(arguments.len(), || {
                let bytes = named
                    .encode(&names)
                    .map_err(|error| Refusal::of_text(&error))?;
                decode_db_request(&bytes).map_err(|error| {
                    Refusal::not_run(WireFaultCode::InvalidRequest, error.to_string())
                })
            });
            let mut request = encoded?;
            confirm(&mut request, &key)?;
            let reply_names = self.reply_names(admitted, &named, &names, &request);
            let asked = Asked::of(&request);

            record.started();
            #[cfg(test)]
            self.services.before_handler.wait().await;
            let numeric = self.handle(admitted, request, record.request_id()).await?;
            let small = small_reply(&numeric.bytes);
            // Nothing ran against a dictionary that is not the live one.
            if asked.declares && !repeated && small.as_ref().is_some_and(is_moved) {
                repeated = true;
                continue;
            }
            record.ended(match &small {
                Some(DbResponse::Error { .. }) => RequestOutcome::Refused,
                _ => RequestOutcome::Answered,
            });
            self.note_opened(admitted, asked, &numeric.bytes, &reply_names.plan, record);
            return self.name(admitted, &reply_names, &numeric.bytes).await;
        }
    }

    /// The names of the request with their ids, those registered that a write
    /// brings. Before the first is registered, the request is asked for every
    /// refusal it would get anyway.
    async fn names(
        &self,
        admitted: &AdmittedRequest,
        named: &NamedRequest,
        draft: &DbRequest,
        record: &RequestRecord,
    ) -> Result<Prepared, Refusal> {
        let handler = &self.services.handler;
        let Some(db) = named.db() else {
            return Ok(Prepared::Names(Names::new()));
        };
        let dictionaries = Dictionaries::new(handler.db(), admitted.session(), db);
        // The second round is for a repository that was replaced in between.
        for _ in 0..2 {
            let (names, missing) = dictionaries.ids_of(named.wanted()).await?;
            if missing.is_empty() {
                return Ok(Prepared::Names(names));
            }
            let refused = handler
                .refused_before_names(admitted.session(), draft)
                .await;
            if let Some(refusal) = refused {
                return Ok(Prepared::Refused(encoded(&refusal)?));
            }
            let registrations = dictionaries
                .registrations(&missing, self.limits.batch_operations)
                .await?;
            for registration in registrations {
                let numeric = self
                    .handle(admitted, registration, record.request_id())
                    .await
                    .map_err(|_| unregistered(WireFaultCode::Internal))?;
                match decode_db_response(&numeric.bytes) {
                    Ok(reply) if is_moved(&reply) => break,
                    Ok(DbResponse::Batch { .. }) => {}
                    Ok(DbResponse::Error { fault }) => return Err(unregistered(fault.code)),
                    _ => return Err(unregistered(WireFaultCode::Internal)),
                }
            }
        }
        // The names just registered are read above in the second round; a third
        // is not worth it.
        let (names, missing) = dictionaries.ids_of(named.wanted()).await?;
        if missing.is_empty() {
            return Ok(Prepared::Names(names));
        }
        Err(Refusal::not_now(
            WireFaultCode::DictionaryMismatch,
            "a repository of the request is being replaced",
        ))
    }

    /// Give a request to the handler of every transport. Its task-local slots
    /// are set as for a request of a stream connection.
    async fn handle(
        &self,
        admitted: &AdmittedRequest,
        request: DbRequest,
        request_id: u32,
    ) -> Result<Numeric, Refusal> {
        let handler = &self.services.handler;
        let session = admitted.session();
        let conn = ConnectionServices::without_push(0);
        let (reply, budget) = run_with_handoff(with_projected_reply_slot(|| {
            handler.handle_decoded_with_request_id(session, request, &conn, Some(request_id))
        }))
        .await;
        match reply {
            Ok(bytes) => Ok(Numeric {
                bytes,
                _budget: budget,
            }),
            // Only a reply that could not be encoded ends here.
            Err(_) => Err(Refusal::not_shown(
                WireFaultCode::Internal,
                "the request was given to the database and its reply was lost",
                Outcome::Unknown,
            )),
        }
    }

    /// A page is named by the request that opened its cursor.
    fn reply_names(
        &self,
        admitted: &AdmittedRequest,
        named: &NamedRequest,
        names: &Names,
        request: &DbRequest,
    ) -> ReplyNames {
        if let DbRequest::FetchNext { cursor_id, .. } = request {
            let registry = self.services.handler.cursor_registry();
            let sid = admitted.identity().as_bytes();
            if let Ok(cursor) = registry.get_owned(cursor_id.0, sid) {
                if let Some(plan) = cursor.reply_plan() {
                    return ReplyNames {
                        plan: plan.clone(),
                        db: Some(cursor.db().to_owned()),
                    };
                }
            }
        }
        ReplyNames {
            plan: named.reply_plan(names),
            db: named.db().map(str::to_owned),
        }
    }

    /// Remember what the request opened, and keep the plan of a new cursor with
    /// it for its later pages.
    fn note_opened(
        &self,
        admitted: &AdmittedRequest,
        asked: Asked,
        numeric: &[u8],
        plan: &ReplyPlan,
        record: &mut RequestRecord,
    ) {
        if !asked.opens {
            return;
        }
        match off_worker(numeric.len(), || decode_db_response(numeric)) {
            Ok(DbResponse::TxOpened { .. }) => record.opened(Opened::Transaction),
            Ok(DbResponse::CursorPage { cursor_id, .. }) => {
                let registry = self.services.handler.cursor_registry();
                let sid = admitted.identity().as_bytes();
                // A cursor whose first page was the last is not kept.
                if let Ok(cursor) = registry.get_owned(cursor_id.0, sid) {
                    cursor.keep_reply_plan(plan.clone());
                    record.opened(Opened::Cursor(cursor_id.0));
                }
            }
            _ => {}
        }
    }

    /// The numeric reply in the named form. By now the request has run, and a
    /// refusal says so.
    async fn name(
        &self,
        admitted: &AdmittedRequest,
        names: &ReplyNames,
        numeric: &[u8],
    ) -> Result<Vec<u8>, Refusal> {
        let not_shown = |kind: NamedErrorKind| {
            let outcome = outcome_of_reply(numeric);
            match kind {
                NamedErrorKind::Limit => Refusal::not_shown(
                    WireFaultCode::ResultTooLarge,
                    format!(
                        "the request has run and its reply is over {} bytes, so it is not shown: \
                         do not repeat a write; read less at once with `limit` or `select`",
                        self.limits.reply_bytes
                    ),
                    outcome,
                ),
                _ => Refusal::not_shown(
                    WireFaultCode::Internal,
                    "the request has run and its reply could not be named, so it is not shown: do \
                     not repeat a write",
                    outcome,
                ),
            }
        };
        let wanted = off_worker(numeric.len(), || wanted_ids(&names.plan, numeric))
            .map_err(|error| not_shown(error.kind))?;
        let handler = &self.services.handler;
        let ids = Dictionaries::new(
            handler.db(),
            admitted.session(),
            names.db.as_deref().unwrap_or_default(),
        )
        .names_of(&wanted)
        .await;
        off_worker(numeric.len(), || {
            render(&names.plan, numeric, &ids, self.limits.reply_bytes)
        })
        .map_err(|error| not_shown(error.kind))
    }
}

/// The names of a request, or the refusal it gets without them.
enum Prepared {
    Names(Names),
    Refused(Vec<u8>),
}

/// What the reply will be looked at for.
#[derive(Clone, Copy)]
struct Asked {
    /// Declares dictionaries, so it can be refused for one that moved.
    declares: bool,
    /// Opens a transaction or a cursor.
    opens: bool,
}

impl Asked {
    fn of(request: &DbRequest) -> Self {
        Self {
            declares: matches!(
                request,
                DbRequest::Execute { .. }
                    | DbRequest::TxExecute { .. }
                    | DbRequest::CreateCursor { .. }
                    | DbRequest::GetRecord { .. }
            ),
            opens: matches!(
                request,
                DbRequest::TxBegin { .. } | DbRequest::CreateCursor { .. }
            ),
        }
    }
}

fn small_reply(numeric: &[u8]) -> Option<DbResponse> {
    (numeric.len() <= SMALL_REPLY_BYTES)
        .then(|| decode_db_response(numeric).ok())
        .flatten()
}

/// Whether the server refused a declared dictionary, which it does before any
/// operation runs, or undid a transaction for it.
fn is_moved(reply: &DbResponse) -> bool {
    match reply {
        DbResponse::Error { fault } => fault.code == WireFaultCode::DictionaryMismatch,
        DbResponse::Batch { response } | DbResponse::TxBatch { response } => {
            let transaction = response.transaction.as_ref();
            transaction.and_then(|transaction| transaction.abort_reason())
                == Some(TransactionAbortReason::DictionaryMismatch)
        }
        _ => false,
    }
}

fn encoded(reply: &DbResponse) -> Result<Vec<u8>, Refusal> {
    encode_reply(reply).map_err(|error| {
        tracing::error!(%error, "a refusal could not be encoded");
        Refusal::not_run(WireFaultCode::Internal, "the request was refused")
    })
}

fn unregistered(code: WireFaultCode) -> Refusal {
    const MESSAGE: &str = "the field names the request brings could not be registered, so it was \
         not run";
    match code {
        WireFaultCode::ServerBusy | WireFaultCode::Internal | WireFaultCode::Timeout => {
            Refusal::not_now(code, MESSAGE)
        }
        _ => Refusal::not_run(code, MESSAGE),
    }
}

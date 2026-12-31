//! One request from its text to its reply.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_query_named::server::{
    parse_with_draft, render, wanted_ids, Ids, NamedRequest, Names, Rendered, ReplyPlan,
};
use shamir_query_named::{NamedErrorKind, Outcome};
use shamir_query_types::batch::{TransactionInfo, TransactionStatus};
use shamir_query_types::wire::preflight::{decode_db_request, decode_db_response, encode_reply};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};
use shamir_transport_jack::{JackDispatchError, JackReply};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::super::identity::{AdmittedRequest, DirectoryKeys, KeySessions};
use super::super::listener::JackServices;
use super::super::observe::{subnet_name, RequestOutcome, RequestRecord};
use super::super::reply::{cursor_of_page, not_applied, Held, HeldKind, Refusal};
use super::confirm::{confirm, Unconfirmed};
use super::dictionaries::Dictionaries;
use super::kinds::{excluded, may_repeat, operation, NEW_LOGIN};
use super::off_worker::off_worker;
use crate::byte_budget::{run_with_handoff, ByteBudgetGuard};
use crate::db_handler::subscribe_handler::with_projected_reply_slot;
use crate::db_handler::ShamirDbHandler;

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

/// One request as the transport hands it over: its signature was checked.
pub(in crate::engine::server::jack) struct Call {
    pub(in crate::engine::server::jack) key_id: String,
    pub(in crate::engine::server::jack) peer: IpAddr,
    pub(in crate::engine::server::jack) arguments: Vec<u8>,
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

/// A request as the handler takes it, and what its reply needs. What was read of
/// its text is gone by then: the tree of a large one takes far more than the
/// text.
struct Ready {
    request: DbRequest,
    /// Names the reply: the plan of the request, or that of the cursor a page
    /// belongs to.
    plan: ReplyPlan,
    may_repeat: bool,
    /// Opens a transaction or a cursor.
    opens: bool,
    /// What ends when the reply cannot be shown.
    useless_without_reply: Option<HeldKind>,
    /// What is left of the request after that. Operations on records wait for the
    /// commit; administrative ones are in effect at once, and a rollback does not
    /// undo them.
    left_when_ended: Outcome,
}

enum Prepared {
    Ready(Box<Ready>),
    /// The refusal of the server, without a look at the names.
    Refused(Vec<u8>),
}

/// The names of a request, or the refusal it gets without them.
enum Resolved {
    Names(Names),
    Refused(Vec<u8>),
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

    /// Run one request to its end, also when its caller has gone. `cut` is
    /// cancelled when the transport waits no longer.
    pub(in crate::engine::server::jack) async fn run(
        self: Arc<Self>,
        call: Call,
        cut: CancellationToken,
        to_transport: oneshot::Sender<Answer>,
    ) {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let mut record = RequestRecord::new(Arc::clone(&self.services.audit), request_id);
        // The answer is asked first: the handler opens a transaction or a cursor
        // and returns without waiting again, so `record` always hears of it.
        let answer = tokio::select! {
            biased;
            answer = Box::pin(self.answer(&call, &mut record)) => answer,
            () = cut.cancelled() => return,
        };
        // The record goes with the reply and learns whether it was delivered. On
        // each way it can take it is dropped, and then settles the request.
        let answer = answer.map(|json| JackReply {
            json,
            receipt: Some(Box::new(record)),
        });
        drop(to_transport.send(answer));
    }

    async fn answer(
        &self,
        call: &Call,
        record: &mut RequestRecord,
    ) -> Result<Vec<u8>, JackDispatchError> {
        // The transport knows the key from memory; the store decides.
        let Some(holder) = self.keys.holder(&call.key_id) else {
            if let Ok(now) = UnixNanos::try_now() {
                let reason = "key_not_active";
                self.sessions
                    .audit_refused(&call.key_id, "", reason, call.peer, now.0);
            }
            return Err(JackDispatchError::Forbidden);
        };
        let served = match self.sessions.admit(&call.key_id, &holder, call.peer) {
            Ok(admitted) => {
                record.called_by(&admitted, subnet_name(call.peer));
                self.serve(&admitted, &call.arguments, record).await
            }
            Err(refusal) => Err(refusal.into()),
        };
        Ok(served.unwrap_or_else(|refusal: Refusal| {
            if refusal.has_run() {
                record.not_shown();
            } else {
                record.ended(RequestOutcome::NotRun);
            }
            refusal.into_json(record.request_id())
        }))
    }

    async fn serve(
        &self,
        admitted: &AdmittedRequest,
        arguments: &[u8],
        record: &mut RequestRecord,
    ) -> Result<Vec<u8>, Refusal> {
        // Read again from its text for the second attempt.
        for _ in 0..2 {
            let reply = self.attempt(admitted, arguments, record).await?;
            if let Some(reply) = reply {
                return Ok(reply);
            }
        }
        // Nothing has run, and the next request reads the dictionary anew.
        Err(Refusal::not_now(
            WireFaultCode::DictionaryMismatch,
            "a repository of the request is being replaced",
        ))
    }

    /// Give the request to the handler; `None` when it did not run because a
    /// dictionary moved, and may be tried again.
    async fn attempt(
        &self,
        admitted: &AdmittedRequest,
        arguments: &[u8],
        record: &mut RequestRecord,
    ) -> Result<Option<Vec<u8>>, Refusal> {
        let ready = match self.prepare(admitted, arguments, record).await? {
            Prepared::Ready(ready) => *ready,
            Prepared::Refused(reply) => return Ok(Some(reply)),
        };
        let Ready {
            request,
            plan,
            may_repeat,
            opens,
            useless_without_reply,
            left_when_ended,
        } = ready;
        record.starts(
            self.moved_by(admitted, &request),
            useless_without_reply,
            left_when_ended,
        );
        #[cfg(test)]
        self.services.seams.before_handler.wait().await;
        let numeric = self.handle(admitted, request, record.request_id()).await?;
        #[cfg(test)]
        self.services.seams.after_handler.wait().await;
        let small = small_reply(&numeric.bytes);
        if may_repeat && small.as_ref().is_some_and(is_moved) {
            record.did_not_run();
            return Ok(None);
        }
        record.ended(if small.as_ref().is_some_and(is_refused) {
            RequestOutcome::Refused
        } else {
            RequestOutcome::Answered
        });
        if opens {
            record.opened(self.opened_by(admitted, small, &numeric.bytes, &plan));
        }
        let Rendered { outcome, text } = self.name(admitted, &plan, &numeric.bytes).await;
        record.left(outcome);
        let text = text.map_err(|error| {
            let rolled_back = record.not_shown() == Some(HeldKind::Transaction);
            let ended = useless_without_reply.map(|kind| (kind, rolled_back));
            self.not_shown(error.kind, record.left_now(), ended)
        });
        text.map(Some)
    }

    /// Everything before the handler.
    async fn prepare(
        &self,
        admitted: &AdmittedRequest,
        arguments: &[u8],
        record: &mut RequestRecord,
    ) -> Result<Prepared, Refusal> {
        let parsed = off_worker(arguments.len(), || parse_with_draft(arguments));
        let (named, mut draft) = parsed.map_err(|error| Refusal::of_text(&error))?;
        record.asks_for(operation(&draft), named.changes());
        if let Some(way_out) = excluded(&draft) {
            return Err(Refusal::not_run(
                WireFaultCode::UnsupportedOperation,
                way_out,
            ));
        }
        if ShamirDbHandler::needs_new_login(admitted.session(), &draft) {
            return Err(Refusal::not_run(WireFaultCode::PermissionDenied, NEW_LOGIN));
        }
        let key = admitted.session().hmac_key();
        confirm(&mut draft, &key)?;
        let superuser = admitted.session().permissions.is_superuser;
        if let Some(unconfirmed) = Unconfirmed::of(&named, &draft, superuser) {
            // The refusals the server has before this one are its own.
            let handler = &self.services.handler;
            let session = admitted.session();
            let refused = handler.refused_before_names(session, &draft).await;
            let refused = match refused.filter(|refusal| !lacks_a_tag(refusal)) {
                None => handler.refused_migration(session, &draft).await,
                refused => refused,
            };
            return match refused {
                Some(refusal) => {
                    self.refused(admitted, &named, &encoded(&refusal)?, record)
                        .await
                }
                None => Err(unconfirmed.refusal(self.limits.reply_bytes)),
            };
        }
        let resolved = self
            .names(admitted, &named, &draft, record.request_id())
            .await?;
        drop(draft);
        let names = match resolved {
            Resolved::Names(names) => names,
            Resolved::Refused(numeric) => {
                return self.refused(admitted, &named, &numeric, record).await;
            }
        };
        let encoded = off_worker(arguments.len(), || {
            let bytes = named
                .encode(&names)
                .map_err(|error| Refusal::of_text(&error))?;
            decode_db_request(&bytes)
                .map_err(|error| Refusal::not_run(WireFaultCode::InvalidRequest, error.to_string()))
        });
        let mut request = encoded?;
        confirm(&mut request, &key)?;
        Ok(Prepared::Ready(Box::new(Ready {
            plan: self.plan_of(admitted, &named, &names, &request),
            may_repeat: may_repeat(&request),
            left_when_ended: if named.administers() {
                Outcome::Unknown
            } else {
                Outcome::NotApplied
            },
            opens: matches!(
                request,
                DbRequest::TxBegin { .. } | DbRequest::CreateCursor { .. }
            ),
            // A commit is not here: after it there is nothing left to roll back.
            useless_without_reply: match &request {
                DbRequest::TxBegin { .. } | DbRequest::TxExecute { .. } => {
                    Some(HeldKind::Transaction)
                }
                DbRequest::CreateCursor { .. } | DbRequest::FetchNext { .. } => {
                    Some(HeldKind::Cursor)
                }
                _ => None,
            },
            request,
        })))
    }

    /// The named form of a refusal the server gave before it was asked to run the
    /// request.
    async fn refused(
        &self,
        admitted: &AdmittedRequest,
        named: &NamedRequest,
        numeric: &[u8],
        record: &mut RequestRecord,
    ) -> Result<Prepared, Refusal> {
        record.ended(RequestOutcome::Refused);
        let plan = named.reply_plan(&Names::new());
        match self.name(admitted, &plan, numeric).await.text {
            Ok(text) => Ok(Prepared::Refused(not_applied(text))),
            Err(_) => Err(Refusal::not_run(
                WireFaultCode::Internal,
                "the request was refused",
            )),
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
        request_id: u32,
    ) -> Result<Resolved, Refusal> {
        let handler = &self.services.handler;
        let Some(db) = named.db() else {
            return Ok(Resolved::Names(Names::new()));
        };
        let dictionaries = Dictionaries::new(handler.db(), admitted.session(), db);
        // The second round is for a repository that was replaced in between.
        for _ in 0..2 {
            let (names, missing) = dictionaries.ids_of(named.wanted()).await?;
            if missing.is_empty() {
                return Ok(Resolved::Names(names));
            }
            let refused = handler
                .refused_before_names(admitted.session(), draft)
                .await;
            if let Some(refusal) = refused {
                return Ok(Resolved::Refused(encoded(&refusal)?));
            }
            let registrations = dictionaries
                .registrations(&missing, self.limits.batch_operations)
                .await?;
            for registration in registrations {
                let numeric = self
                    .handle(admitted, registration, request_id)
                    .await
                    .map_err(|_| Refusal::unregistered(WireFaultCode::Internal))?;
                match decode_db_response(&numeric.bytes) {
                    Ok(reply) if is_moved(&reply) => break,
                    Ok(DbResponse::Batch { .. }) => {}
                    Ok(DbResponse::Error { fault }) => {
                        return Err(Refusal::unregistered(fault.code));
                    }
                    _ => return Err(Refusal::unregistered(WireFaultCode::Internal)),
                }
            }
        }
        // The names just registered are read above in the second round; a third
        // is not worth it.
        let (names, missing) = dictionaries.ids_of(named.wanted()).await?;
        if missing.is_empty() {
            return Ok(Resolved::Names(names));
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
    fn plan_of(
        &self,
        admitted: &AdmittedRequest,
        named: &NamedRequest,
        names: &Names,
        request: &DbRequest,
    ) -> ReplyPlan {
        let own = || named.reply_plan(names);
        let DbRequest::FetchNext { cursor_id, .. } = request else {
            return own();
        };
        let registry = self.services.handler.cursor_registry();
        let cursor = registry.get_owned(cursor_id.0, admitted.identity().as_bytes());
        let kept = cursor.ok().and_then(|cursor| cursor.reply_plan().cloned());
        kept.unwrap_or_else(own)
    }

    /// The transaction or cursor the request works on, which moves with it.
    fn moved_by(&self, admitted: &AdmittedRequest, request: &DbRequest) -> Option<Held> {
        let handler = &self.services.handler;
        let sid = admitted.identity().as_bytes();
        match request {
            DbRequest::TxExecute { tx_handle, .. }
            | DbRequest::TxCommit { tx_handle, .. }
            | DbRequest::TxRollback { tx_handle, .. } => {
                Held::transaction(handler, *tx_handle, sid)
            }
            DbRequest::FetchNext { cursor_id, .. } => Held::cursor(handler, cursor_id.0, sid),
            _ => None,
        }
    }

    /// What the request opened. The plan of a new cursor is kept with it for its
    /// later pages.
    fn opened_by(
        &self,
        admitted: &AdmittedRequest,
        small: Option<DbResponse>,
        numeric: &[u8],
        plan: &ReplyPlan,
    ) -> Option<Held> {
        let handler = &self.services.handler;
        let sid = admitted.identity().as_bytes();
        if let Some(DbResponse::TxOpened { tx_handle, .. }) = small {
            return Held::transaction(handler, tx_handle, sid);
        }
        let id = cursor_of_page(numeric)?;
        // A cursor whose first page was the last is not kept.
        let cursor = handler.cursor_registry().get_owned(id, sid).ok()?;
        cursor.keep_reply_plan(plan.clone());
        Held::cursor(handler, id, sid)
    }

    /// The numeric reply in the named form, and what the request did: that is
    /// known also when there is no text.
    async fn name(&self, admitted: &AdmittedRequest, plan: &ReplyPlan, numeric: &[u8]) -> Rendered {
        let rendered_with = |ids: &Ids| {
            off_worker(numeric.len(), || {
                render(plan, numeric, ids, self.limits.reply_bytes)
            })
        };
        let Ok(wanted) = off_worker(numeric.len(), || wanted_ids(plan, numeric)) else {
            return rendered_with(&Ids::new());
        };
        let dictionaries = Dictionaries::new(
            self.services.handler.db(),
            admitted.session(),
            plan.db().unwrap_or_default(),
        );
        let rendered = rendered_with(&dictionaries.names_of(&wanted).await);
        // Of all errors only this one can pass: a dictionary was not readable.
        match &rendered.text {
            Err(error) if error.kind == NamedErrorKind::Name => {
                rendered_with(&dictionaries.names_of(&wanted).await)
            }
            _ => rendered,
        }
    }

    /// Why an executed request has no reply, and what to do. `ended` is what is
    /// over for the missing reply, and whether by a rollback. `left` is what the
    /// request has left after that.
    fn not_shown(
        &self,
        kind: NamedErrorKind,
        left: Outcome,
        ended: Option<(HeldKind, bool)>,
    ) -> Refusal {
        let limit = self.limits.reply_bytes;
        let (code, why) = match kind {
            NamedErrorKind::Limit => (
                WireFaultCode::ResultTooLarge,
                format!("the reply is over {limit} bytes"),
            ),
            NamedErrorKind::Replaced => (
                WireFaultCode::RepositoryReplaced,
                "the repository was replaced, and the field names of the reply with it".to_owned(),
            ),
            _ => (
                WireFaultCode::Internal,
                "the reply could not be named".to_owned(),
            ),
        };
        let what_now = match ended {
            Some((HeldKind::Transaction, false)) => {
                "so it is not shown, and the transaction is over: read what it was to change \
                 before you begin it again"
            }
            Some((HeldKind::Transaction, true)) if left == Outcome::NotApplied => {
                "so it is not shown, and the transaction was rolled back: begin it again and read \
                 less at once with `limit` or `select`"
            }
            Some((HeldKind::Transaction, true)) => {
                "so it is not shown, and the transaction was rolled back, but not the \
                 administrative operations of this request: look at what they did, then begin the \
                 transaction again"
            }
            Some((HeldKind::Cursor, _)) => {
                "so the page is not shown, and the cursor was closed: open it again with a smaller \
                 `page_size`"
            }
            None if left == Outcome::NotApplied => {
                "so it is not shown; nothing of the request is in effect"
            }
            None => {
                "so it is not shown, but the request has run: do not repeat a write; read less at \
                 once with `limit` or `select`"
            }
        };
        Refusal::not_shown(code, format!("{why}, {what_now}"), left)
    }
}

fn small_reply(numeric: &[u8]) -> Option<DbResponse> {
    (numeric.len() <= SMALL_REPLY_BYTES)
        .then(|| decode_db_response(numeric).ok())
        .flatten()
}

/// Whether the server refused a dictionary that is not the live one. Whether
/// nothing ran then is told by [`may_repeat`].
fn is_moved(reply: &DbResponse) -> bool {
    matches!(
        reply,
        DbResponse::Error { fault } if fault.code == WireFaultCode::DictionaryMismatch
    )
}

/// Whether the reply is an `error` in the named form: a refusal, or a
/// transaction that is not committed.
fn is_refused(reply: &DbResponse) -> bool {
    let open_end =
        |transaction: &TransactionInfo| transaction.status != TransactionStatus::Committed;
    match reply {
        DbResponse::Error { .. } | DbResponse::AsOfVisibilityTimeout { .. } => true,
        DbResponse::Batch { response } | DbResponse::TxBatch { response } => {
            response.transaction.as_ref().is_some_and(open_end)
        }
        DbResponse::TxCommitted { transaction } => open_end(transaction),
        _ => false,
    }
}

fn encoded(reply: &DbResponse) -> Result<Vec<u8>, Refusal> {
    encode_reply(reply).map_err(|error| {
        tracing::error!(%error, "a refusal could not be encoded");
        Refusal::not_run(WireFaultCode::Internal, "the request was refused")
    })
}

/// Whether the server missed a confirmation, which the listener tells better.
fn lacks_a_tag(refusal: &DbResponse) -> bool {
    matches!(
        refusal,
        DbResponse::Error { fault } if fault.code == WireFaultCode::HmacRequired
    )
}

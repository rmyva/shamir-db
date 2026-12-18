//! [`Client`] methods for the online logical-dump export job (R3 step 2b):
//! `start_export` / `export_status` / `cancel_export` and the typed receipt
//! decode. The job is session-bound on the server; every send goes through
//! the ordinary [`Client::execute`](crate::Client::execute) path on THIS
//! session.
//!
//! Production servers enable the runner only in normal `ReadWrite` mode
//! with a configured private `security.export_root` and experimental
//! storage migrations disabled. After authorization and form checks, all
//! three operations return `online_export_not_configured` without a root.
//! With a root, `StartExport` returns `online_export_unavailable` on a
//! read-only server, with experimental storage migrations enabled, or when
//! the transport cannot tie cancellation to the connection lifetime. If
//! the runner is disabled with a configured root, status and cancel return
//! `online_export_not_found` because there is no visible job.
//!
//! Every operation uses `db` as the request database envelope. The start
//! payload names the database to export and must match that envelope; its
//! repository and table options narrow that database scope. Status and cancel
//! carry no database in their operation payloads and resolve a job only on
//! the same native SCRAM session and database envelope as its start.

use serde::de::DeserializeOwned;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::migration::{
    cancel_export as cancel_export_op, export_status as export_status_op,
};
use shamir_query_types::admin::{ExportCancelReceipt, ExportStartReceipt, ExportStatusReceipt};
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::read::{OpSlot, QueryRecord, TypedReplyDto};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_types::types::value::QueryValue;

use crate::client::Client;
use crate::error::ClientError;

const START_EXPORT_ALIAS: &str = "start_export";
const EXPORT_STATUS_ALIAS: &str = "export_status";
const CANCEL_EXPORT_ALIAS: &str = "cancel_export";

impl Client {
    /// Start an online logical-dump export job (R3 step 2b).
    ///
    /// The call runs on THIS client's native SCRAM session, and the job it
    /// starts is bound to that same session: [`Client::export_status`] and
    /// [`Client::cancel_export`] resolve only on the SAME native SCRAM
    /// session (and the same envelope database); no later session can
    /// observe the job.
    ///
    /// No output path is accepted on the wire: the server writes only
    /// under its configured private export root and reports only an
    /// opaque artifact name. Perimeter authorization denies the request
    /// with [`ClientError::Db`] (`permission_denied`); if the runner is
    /// enabled, its scope authorization denies it with `export_scope_denied`
    /// (including failed read/manage checks). Neither denial starts a job.
    /// A server without the export root configured answers the typed
    /// `online_export_not_configured` rejection; a request whose form is
    /// not a standalone single-op batch answers the typed
    /// `online_export_invalid_form` rejection.
    ///
    /// # Lost responses
    ///
    /// No blind retry, ever. A definitive pre-registration rejection
    /// such as `online_export_not_configured` means no job was started.
    /// An `internal_error` can occur after job registration and does not
    /// prove that no job started. An undecodable response
    /// ([`ClientError::Protocol`]), a request timeout
    /// ([`ClientError::RequestTimeout`]) or a connection close
    /// ([`ClientError::ConnectionClosed`]) also leaves the outcome unknown.
    /// Resolve an uncertain start with [`Client::export_status`] on the
    /// same session, never by resending the start. The server's job
    /// registry is authoritative. A request timeout reclaims the request
    /// ID without closing the session. After a connection close, no later
    /// session can observe that job, and this client makes no claim about
    /// post-close cleanup.
    ///
    /// # Cancel-safety
    ///
    /// cancel-safe: NO — dropping or cancelling this future after the
    /// batch was sent leaves the start's outcome UNKNOWN exactly like a
    /// lost response; resolve with `export_status`, never resend.
    pub async fn start_export(
        &self,
        db: &str,
        start: shamir_query_builder::ddl::migration::StartExport,
    ) -> Result<ExportStartReceipt, ClientError> {
        let (response, slot) = self
            .execute_export_op(db, START_EXPORT_ALIAS, start.build())
            .await?;
        export_receipt(&response, slot, START_EXPORT_ALIAS, self.body_codec)
    }

    /// Query the status of this session's logical-export job (read-only;
    /// safe to repeat).
    ///
    /// The server reports the CURRENT (or most recent) job of its single
    /// server-wide slot — only while the visible record still belongs to
    /// this session and database, and only until the next start replaces
    /// the record; afterwards status answers the server's typed no-job
    /// answer. No state is guessed client-side. This is the ONLY
    /// sanctioned resolution path for an uncertain
    /// [`Client::start_export`] — see its lost-response contract.
    pub async fn export_status(&self, db: &str) -> Result<ExportStatusReceipt, ClientError> {
        let (response, slot) = self
            .execute_export_op(db, EXPORT_STATUS_ALIAS, export_status_op())
            .await?;
        export_receipt(&response, slot, EXPORT_STATUS_ALIAS, self.body_codec)
    }

    /// Cancel this session's logical-export job.
    ///
    /// A success receipt with `cancelled == true` means the cancel REQUEST
    /// was accepted (the signal was delivered onto a live job) — NOT that
    /// the cleanup has finished; use [`Client::export_status`] to observe
    /// the cleanup and the terminal phase. A receipt with `cancelled ==
    /// false` means the visible job already reached its noncancellable
    /// publication window or terminal state (including a successful
    /// post-publication cancel): the artifact stands, nothing was undone.
    /// A definitive [`ClientError::Db`] rejection is final;
    /// a lost response leaves the cancel's effect unknown (the job may or
    /// may not have observed it) — resolve with [`Client::export_status`],
    /// never by resending the cancel. The same loss-class limits as
    /// [`Client::start_export`] apply: a decode failure or a request
    /// timeout is resolvable on THIS session; a connection close cannot
    /// resolve the session-bound job at all (no later session can observe
    /// it).
    pub async fn cancel_export(&self, db: &str) -> Result<ExportCancelReceipt, ClientError> {
        let (response, slot) = self
            .execute_export_op(db, CANCEL_EXPORT_ALIAS, cancel_export_op())
            .await?;
        export_receipt(&response, slot, CANCEL_EXPORT_ALIAS, self.body_codec)
    }

    async fn execute_export_op(
        &self,
        db: &str,
        alias: &str,
        op: BatchOp,
    ) -> Result<(BatchResponse, OpSlot), ClientError> {
        let mut batch = Batch::new();
        let slot = OpSlot(batch.op(alias, op).slot());
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        let (response, _codec) = self
            .roundtrip_with_codec(&DbRequest::Execute {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: db.to_string(),
                batch,
            })
            .await?;
        match response {
            DbResponse::Batch { response } => Ok((response, slot)),
            _ => Err(ClientError::Protocol("expected Batch response".into())),
        }
    }
}

fn export_receipt<T: DeserializeOwned + ExportReceiptDto>(
    response: &BatchResponse,
    slot: OpSlot,
    alias: &str,
    codec: BodyCodec,
) -> Result<T, ClientError> {
    let result = response.results.get(&slot).ok_or_else(|| {
        ClientError::Protocol(format!(
            "op slot {} ({alias}) result missing from batch response",
            slot.0
        ))
    })?;
    if response.results.len() != 1 {
        return Err(ClientError::Protocol(format!(
            "{alias} result must be the ONLY result in the batch response"
        )));
    }
    let [record] = result.records.as_slice() else {
        return Err(ClientError::Protocol(format!(
            "{alias} must carry exactly one record"
        )));
    };
    match record {
        QueryRecord::Direct(payload) if codec == BodyCodec::Named => {
            let QueryValue::Map(payload) = payload else {
                return Err(ClientError::Protocol(format!(
                    "{alias} payload is not a direct map record"
                )));
            };
            let bytes = rmp_serde::to_vec_named(payload)
                .map_err(|_| ClientError::Protocol(format!("{alias} payload encode failed")))?;
            rmp_serde::from_slice(&bytes)
                .map_err(|_| ClientError::Protocol(format!("{alias} payload decode failed")))
        }
        QueryRecord::Direct(_) => Err(ClientError::Protocol(format!(
            "{alias} numeric payload is not a typed receipt record"
        ))),
        QueryRecord::TypedReply(reply) => T::from_typed_reply((**reply).clone()),
        QueryRecord::IdBytes(_) | QueryRecord::Inserted(_) => Err(ClientError::Protocol(format!(
            "{alias} payload is not a typed receipt record"
        ))),
        // Numeric row tags 22/23/25 carry application rows, never a
        // receipt DTO — the typed record-slot envelope is the only
        // sanctioned carrier, so refuse these without guessing.
        QueryRecord::Full(..) | QueryRecord::Projection(..) | QueryRecord::Result(..) => {
            Err(ClientError::Protocol(format!(
                "{alias} numeric row record is not a typed receipt record"
            )))
        }
    }
}

trait ExportReceiptDto: DeserializeOwned {
    fn from_typed_reply(reply: TypedReplyDto) -> Result<Self, ClientError>;
}

impl ExportReceiptDto for ExportStartReceipt {
    fn from_typed_reply(reply: TypedReplyDto) -> Result<Self, ClientError> {
        match reply {
            TypedReplyDto::ExportStartReceipt(value) => Ok(value),
            _ => Err(ClientError::Protocol(
                "start_export reply type mismatch".to_string(),
            )),
        }
    }
}

impl ExportReceiptDto for ExportStatusReceipt {
    fn from_typed_reply(reply: TypedReplyDto) -> Result<Self, ClientError> {
        match reply {
            TypedReplyDto::ExportStatusReceipt(value) => Ok(value),
            _ => Err(ClientError::Protocol(
                "export_status reply type mismatch".to_string(),
            )),
        }
    }
}

impl ExportReceiptDto for ExportCancelReceipt {
    fn from_typed_reply(reply: TypedReplyDto) -> Result<Self, ClientError> {
        match reply {
            TypedReplyDto::ExportCancelReceipt(value) => Ok(value),
            _ => Err(ClientError::Protocol(
                "cancel_export reply type mismatch".to_string(),
            )),
        }
    }
}

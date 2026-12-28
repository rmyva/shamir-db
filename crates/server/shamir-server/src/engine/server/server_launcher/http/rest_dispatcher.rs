//! REST dispatch of numeric requests over the shared `RequestHandler`, with
//! the operations REST excludes refused before execution.

use shamir_query_types::wire::preflight::{decode_db_request, peek_query_version};
use std::sync::Arc;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_query_types::batch::{BatchOp, BatchTreeVisitor};
use shamir_query_types::wire::DbRequest;
use shamir_transport_http::{
    RestDispatchError, RestDispatchFuture, RestDispatcher, RestHeld, RestReply,
    RestUnsupportedOperation, VerifiedRestSession,
};

/// Dispatches authenticated numeric request bodies to the wire handler.
pub(in crate::engine::server::server_launcher) struct RestDispatcherImpl {
    handler: Arc<dyn RequestHandler>,
}

impl RestDispatcherImpl {
    /// Build a dispatcher over the shared wire handler.
    pub(in crate::engine::server::server_launcher) fn new(
        handler: Arc<dyn RequestHandler>,
    ) -> Self {
        Self { handler }
    }
}

/// The excluded operation (if any) requested by `request`.
///
/// Batch payloads are walked, nested batches included, so an excluded op is
/// refused before the batch reaches the engine.
fn unsupported_operation(request: &DbRequest) -> Option<RestUnsupportedOperation> {
    match request {
        DbRequest::TxBegin { .. }
        | DbRequest::TxExecute { .. }
        | DbRequest::TxCommit { .. }
        | DbRequest::TxRollback { .. } => Some(RestUnsupportedOperation::Transaction),
        DbRequest::CreateCursor { .. }
        | DbRequest::FetchNext { .. }
        | DbRequest::CancelCursor { .. } => Some(RestUnsupportedOperation::Cursor),
        DbRequest::Repl(_) => Some(RestUnsupportedOperation::Replication),
        DbRequest::ListAuthKeys { .. }
        | DbRequest::BeginAuthKeyEnrollment { .. }
        | DbRequest::AddAuthKey { .. }
        | DbRequest::RevokeAuthKey { .. }
        | DbRequest::CreateScramUser { .. }
        | DbRequest::SetSuperuser { .. }
        | DbRequest::SetReplicator { .. }
        | DbRequest::ChangePasswordChallenge { .. }
        | DbRequest::ChangePasswordVerify(_)
        | DbRequest::Logout { .. }
        | DbRequest::KickSessions { .. }
        | DbRequest::OpenRestSession { .. }
        | DbRequest::IssueRestNonces { .. } => {
            Some(RestUnsupportedOperation::CredentialAdministration)
        }
        DbRequest::Execute { batch, .. } => BatchTreeVisitor::new(&batch.queries)
            .find_map(|visit| unsupported_batch_op(&visit.entry.op)),
        DbRequest::Ping
        | DbRequest::WaitForVisibility { .. }
        | DbRequest::GetDdlOpStatus { .. }
        | DbRequest::Status
        | DbRequest::GetRecord { .. } => None,
        // `DbRequest` is `#[non_exhaustive]`: an unknown request is treated
        // as unsupported (refused) rather than silently admitted.
        _ => Some(RestUnsupportedOperation::Unknown),
    }
}

fn unsupported_batch_op(op: &BatchOp) -> Option<RestUnsupportedOperation> {
    match op {
        BatchOp::Subscribe(_) | BatchOp::Unsubscribe(_) => {
            Some(RestUnsupportedOperation::Subscription)
        }
        BatchOp::CreateReplicationProfile(_)
        | BatchOp::DropReplicationProfile(_)
        | BatchOp::CreatePublication(_)
        | BatchOp::DropPublication(_)
        | BatchOp::CreateSubscription(_)
        | BatchOp::DropSubscription(_)
        | BatchOp::AlterSubscription(_)
        | BatchOp::ListPublications(_)
        | BatchOp::ListSubscriptions(_)
        | BatchOp::ReplicationStatus(_) => Some(RestUnsupportedOperation::Replication),
        BatchOp::CancelTx(_) => Some(RestUnsupportedOperation::Transaction),
        BatchOp::CancelCursorAdmin(_) => Some(RestUnsupportedOperation::Cursor),
        BatchOp::CreateUser(_)
        | BatchOp::DropUser(_)
        | BatchOp::GrantRole(_)
        | BatchOp::RevokeRole(_) => Some(RestUnsupportedOperation::CredentialAdministration),
        _ => None,
    }
}

impl RestDispatcher for RestDispatcherImpl {
    fn dispatch<'a>(
        &'a self,
        session: &'a VerifiedRestSession,
        request_id: u32,
        body: &'a [u8],
    ) -> RestDispatchFuture<'a> {
        Box::pin(async move {
            match decode_db_request(body) {
                Ok(request) => {
                    if let Some(unsupported) = unsupported_operation(&request) {
                        return Err(RestDispatchError::Unsupported(unsupported));
                    }
                }
                // The handler answers an unknown language version by name.
                Err(_)
                    if peek_query_version(body)
                        .is_some_and(|v| crate::version::check_query_lang(v).is_err()) => {}
                Err(_) => return Err(RestDispatchError::InvalidRequest),
            }
            let conn = ConnectionServices::without_push(0);
            // The response-byte reservation lives until the reply is written.
            let (result, budget) =
                crate::byte_budget::run_with_handoff(self.handler.handle_with_request_id(
                    &session.session,
                    body,
                    &conn,
                    Some(request_id),
                ))
                .await;
            let body = result.map_err(|_| RestDispatchError::Internal)?;
            Ok(RestReply {
                body,
                retain: budget.map(|budget| Box::new(budget) as RestHeld),
            })
        })
    }
}

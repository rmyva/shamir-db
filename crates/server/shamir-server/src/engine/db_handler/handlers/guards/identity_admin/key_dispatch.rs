//! AUTH-KEY-IMPL — key-administration dispatch.

use std::sync::Arc;

use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::session::Session;
use shamir_query_types::wire::{DbRequest, DbResponse};

use super::super::auth_keys::{
    add_auth_key, begin_enrollment, list_auth_keys, revoke_auth_key, KeyAdminContext,
};
use crate::engine::db_handler::handler::ShamirDbHandler;

/// Assemble the key-administration context for one dispatched request.
fn key_admin_ctx<'a>(handler: &'a ShamirDbHandler, session: &'a Session) -> KeyAdminContext<'a> {
    KeyAdminContext {
        admin: handler.admin.as_ref(),
        session,
        challenges: handler.auth_key_challenges.as_ref(),
    }
}

impl ShamirDbHandler {
    /// Give key enrollment the server identity its signatures must name.
    /// Every clone of the handler sees it.
    pub(crate) fn bind_server_identity(&self, identity: Arc<ServerIdentityState>) {
        self.auth_key_challenges.bind_server_identity(identity);
    }
}

/// Dispatch one of the four key-administration requests.
pub(crate) async fn dispatch_key_admin(
    handler: &ShamirDbHandler,
    session: &Session,
    request: DbRequest,
) -> DbResponse {
    match request {
        DbRequest::ListAuthKeys { for_user } => {
            list_auth_keys(key_admin_ctx(handler, session), for_user)
        }
        DbRequest::BeginAuthKeyEnrollment {
            for_user,
            algorithm,
            public_key,
            label,
        } => {
            let _maintenance = handler.maintenance_admission().await;
            begin_enrollment(
                key_admin_ctx(handler, session),
                for_user,
                algorithm,
                public_key,
                label,
            )
        }
        DbRequest::AddAuthKey {
            for_user,
            challenge_id,
            public_key,
            signature,
        } => {
            let maintenance = handler.maintenance_admission().await;
            add_auth_key(
                key_admin_ctx(handler, session),
                maintenance,
                for_user,
                challenge_id,
                public_key,
                signature,
            )
            .await
        }
        DbRequest::RevokeAuthKey { for_user, kid } => {
            let maintenance = handler.maintenance_admission().await;
            revoke_auth_key(key_admin_ctx(handler, session), maintenance, for_user, kid).await
        }
        _ => crate::db_handler::db_error_response("internal_error", "key-admin dispatch"),
    }
}

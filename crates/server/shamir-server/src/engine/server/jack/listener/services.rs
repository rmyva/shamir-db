//! The parts of the server a mcp-jack request goes through.

use std::sync::Arc;

use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::SessionStore;

#[cfg(test)]
use super::seams::Seams;
use crate::connection::ConnTasks;
use crate::db_handler::ShamirDbHandler;
use crate::user_directory::FjallUserDirectory;

/// The same instances every other listener of the server uses.
#[derive(Clone)]
pub(in crate::engine::server) struct JackServices {
    pub(in crate::engine::server) handler: Arc<ShamirDbHandler>,
    pub(in crate::engine::server) user_dir: Arc<FjallUserDirectory>,
    pub(in crate::engine::server) families: Arc<SessionFamilyStore>,
    pub(in crate::engine::server) sessions: Arc<SessionStore>,
    pub(in crate::engine::server) audit: Arc<AuditChainWriter>,
    pub(in crate::engine::server) tasks: ConnTasks,
    #[cfg(test)]
    pub(in crate::engine::server) seams: Seams,
}

//! The parts of the server a mcp-jack request goes through.

use std::sync::Arc;

use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::SessionStore;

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
    pub(in crate::engine::server) before_handler: BeforeHandler,
}

/// Test seam: awaited each time a request is about to be given to the handler.
#[cfg(test)]
#[derive(Clone, Default)]
pub(in crate::engine::server) struct BeforeHandler(Arc<parking_lot::Mutex<Option<Step>>>);

#[cfg(test)]
type Step = Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>;

#[cfg(test)]
impl BeforeHandler {
    pub(in crate::engine::server::jack) fn set(
        &self,
        step: impl Fn() -> futures_util::future::BoxFuture<'static, ()> + Send + Sync + 'static,
    ) {
        *self.0.lock() = Some(Arc::new(step));
    }

    pub(in crate::engine::server::jack) async fn wait(&self) {
        let step = self.0.lock().clone();
        if let Some(step) = step {
            step().await;
        }
    }
}

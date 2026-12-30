//! The dispatcher of the transport: each request runs as a task of its own.

use std::sync::Arc;

use shamir_transport_jack::{JackDispatchError, JackDispatchFuture, JackDispatcher};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::RequestFlow;
use crate::connection::ConnTasks;

/// Runs requests beside their connections. The future of the transport is
/// dropped at any point: when the caller hangs up, at the deadline, at
/// shutdown. The task then ends the request as the end of a stream connection
/// does, gives back what the caller can no longer use and records the outcome.
pub(in crate::engine::server::jack) struct RequestDispatcher {
    flow: Arc<RequestFlow>,
    /// The requests of this listener, waited for before its sessions end.
    running: TaskTracker,
    /// The tasks a shutdown waits for and aborts last.
    tasks: ConnTasks,
}

impl RequestDispatcher {
    pub(in crate::engine::server::jack) fn new(
        flow: Arc<RequestFlow>,
        running: TaskTracker,
        tasks: ConnTasks,
    ) -> Self {
        Self {
            flow,
            running,
            tasks,
        }
    }
}

impl JackDispatcher for RequestDispatcher {
    fn dispatch<'a>(
        &'a self,
        verified_key_id: &'a str,
        arguments: &'a [u8],
    ) -> JackDispatchFuture<'a> {
        Box::pin(async move {
            let (to_caller, answer) = oneshot::channel();
            let caller = CancellationToken::new();
            let run = Arc::clone(&self.flow).run(
                verified_key_id.to_owned(),
                arguments.to_vec(),
                caller.clone(),
                to_caller,
            );
            // Cancelled when this future is dropped: nobody waits any longer.
            let _waiting = caller.drop_guard();
            // Detached by design: `running` and `tasks` are waited for.
            drop(self.tasks.spawn(self.running.track_future(run)));
            // No answer means that the task panicked or was aborted.
            answer.await.unwrap_or(Err(JackDispatchError::Internal))
        })
    }
}

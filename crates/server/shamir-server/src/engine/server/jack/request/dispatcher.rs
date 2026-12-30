//! The dispatcher of the transport: each request runs as a task of its own.

use std::net::IpAddr;
use std::sync::Arc;

use shamir_transport_jack::{JackDispatchError, JackDispatchFuture, JackDispatcher};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::flow::Call;
use super::RequestFlow;
use crate::connection::ConnTasks;

/// Runs requests beside their connections. The transport waits for a request
/// even when its caller has gone, and drops the future only at the deadline and
/// at shutdown. The task then cuts the request: a write that has begun is asked
/// to stop and finishes on the task the handler gave it.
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
        peer: IpAddr,
        arguments: &'a [u8],
    ) -> JackDispatchFuture<'a> {
        Box::pin(async move {
            let (to_transport, answer) = oneshot::channel();
            let cut = CancellationToken::new();
            let call = Call {
                key_id: verified_key_id.to_owned(),
                peer,
                arguments: arguments.to_vec(),
            };
            let run = Arc::clone(&self.flow).run(call, cut.clone(), to_transport);
            // Cancelled when this future is dropped.
            let _waiting = cut.drop_guard();
            // Detached by design: `running` and `tasks` are waited for.
            drop(self.tasks.spawn(self.running.track_future(run)));
            // No answer means that the task panicked or was aborted.
            answer.await.unwrap_or(Err(JackDispatchError::Internal))
        })
    }
}

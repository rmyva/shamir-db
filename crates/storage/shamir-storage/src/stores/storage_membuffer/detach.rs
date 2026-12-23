//! A future that still finishes when its caller drops it, at no cost to a
//! caller that awaits it to the end.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::runtime::Handle;

/// Runs on the caller's task; only an abandoned one is handed to the runtime.
/// What the future holds is therefore released only once it completes.
pub(super) struct FinishIfDropped<T: Send + 'static> {
    pending: Option<Pin<Box<dyn Future<Output = T> + Send>>>,
}

impl<T: Send + 'static> FinishIfDropped<T> {
    pub(super) fn new(future: impl Future<Output = T> + Send + 'static) -> Self {
        Self {
            pending: Some(Box::pin(future)),
        }
    }
}

impl<T: Send + 'static> Future for FinishIfDropped<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        // Out of `pending` while polled: a panic drops it with the unwind
        // instead of handing it to `drop` to be resumed.
        let Some(mut future) = self.pending.take() else {
            unreachable!("polled after completion");
        };
        let poll = future.as_mut().poll(cx);
        if poll.is_pending() {
            self.pending = Some(future);
        }
        poll
    }
}

impl<T: Send + 'static> Drop for FinishIfDropped<T> {
    fn drop(&mut self) {
        let Some(future) = self.pending.take() else {
            return;
        };
        match Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(future);
            }
            // Nothing can finish it: never release what it holds.
            Err(_) => std::mem::forget(future),
        }
    }
}

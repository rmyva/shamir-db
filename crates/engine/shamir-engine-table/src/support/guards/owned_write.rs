//! A write that is not left half done when its caller goes away.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures::future::BoxFuture;
use tokio::runtime::Handle;

/// Starts a write on the runtime it was polled on.
///
/// Boxed to keep [`Handle`] out of the type of every future that awaits a
/// write: the compiler proves such a future `Send` field by field, `Handle` is
/// about twenty levels deep, and a `tokio::spawn` around a batch then ends in
/// E0275 at the default recursion limit.
type Rescue<T> = Box<dyn FnOnce(BoxFuture<'static, T>) + Send>;

/// Drives an owned write in place, so an ordinary write starts no task. When
/// the caller is dropped in the middle, the rest moves to a task of the same
/// runtime and runs to its end there.
///
/// `work` must own everything it touches, and it must begin before the first
/// await that can make the write durable.
///
/// The write is cut off only where no task can take it over: the runtime is
/// shutting down, there is none, or `work` panicked. What it owns then drops,
/// and an unsettled MVCC version fences the repository.
#[must_use = "the write runs only while this is awaited"]
pub(crate) struct OwnedWrite<T: Send + 'static> {
    work: Option<BoxFuture<'static, T>>,
    /// Set while `work` waits; `None` before the first poll, so a write that
    /// never began does not begin in `drop`.
    rescue: Option<Rescue<T>>,
}

impl<T: Send + 'static> OwnedWrite<T> {
    pub(crate) fn new(work: impl Future<Output = T> + Send + 'static) -> Self {
        Self {
            work: Some(Box::pin(work)),
            rescue: None,
        }
    }
}

impl<T: Send + 'static> Future for OwnedWrite<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let this = self.get_mut();
        // Taken out for the poll: work that panics is not handed over.
        let Some(mut work) = this.work.take() else {
            panic!("OwnedWrite polled after completion");
        };
        let polled = work.as_mut().poll(cx);
        if polled.is_pending() {
            this.work = Some(work);
            if this.rescue.is_none() {
                this.rescue = Handle::try_current().ok().map(rescue_on);
            }
        }
        polled
    }
}

impl<T: Send + 'static> Drop for OwnedWrite<T> {
    fn drop(&mut self) {
        if let (Some(work), Some(rescue)) = (self.work.take(), self.rescue.take()) {
            rescue(work);
        }
    }
}

fn rescue_on<T: Send + 'static>(runtime: Handle) -> Rescue<T> {
    // Detached by design: nobody waits for the result any more. A runtime that
    // shuts down drops the work instead.
    Box::new(move |work| drop(runtime.spawn(work)))
}

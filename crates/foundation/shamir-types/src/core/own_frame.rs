//! Heap futures built outside the caller's stack frame.

use std::future::Future;
use std::pin::Pin;

/// `Box::pin(make())`, with the future built in this frame instead of the caller's.
///
/// An unoptimized build gives every temporary its own stack slot and never reuses one,
/// so a poll function that builds child futures itself (`child().await`, and
/// `Box::pin(child()).await` as well) reserves all of them at once, every match arm
/// included, on every poll. Recursive and deep request paths overflow a 2 MiB worker
/// that way. This frame is gone before the child is first polled.
#[inline(never)]
pub fn on_heap<Fut: Future>(make: impl FnOnce() -> Fut) -> Pin<Box<Fut>> {
    Box::pin(make())
}

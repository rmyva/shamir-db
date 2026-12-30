//! Regressions for retryable listener accept failures.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio_util::sync::CancellationToken;

use crate::server::accept_with_retry;

type FakeFuture<'a> = Pin<Box<dyn Future<Output = io::Result<usize>> + Send + 'a>>;

fn fail_once_then_succeed(attempts: &AtomicUsize) -> FakeFuture<'_> {
    let attempt = attempts.fetch_add(1, Ordering::AcqRel);
    Box::pin(async move {
        if attempt == 0 {
            Err(io::Error::other("EMFILE"))
        } else {
            Ok(attempt)
        }
    })
}

fn always_emfile(_: &AtomicUsize) -> Pin<Box<dyn Future<Output = io::Result<usize>> + Send + '_>> {
    Box::pin(async { Err(io::Error::other("EMFILE")) })
}

#[tokio::test]
async fn accept_retries_emfile_then_returns_success() {
    let attempts = AtomicUsize::new(0);
    let reported = AtomicUsize::new(0);
    let shutdown = CancellationToken::new();

    let accepted = accept_with_retry(&attempts, &fail_once_then_succeed, &shutdown, &|_| {
        reported.fetch_add(1, Ordering::AcqRel);
    })
    .await;

    assert_eq!(accepted, Some(1));
    assert_eq!(attempts.load(Ordering::Acquire), 2);
    assert_eq!(reported.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn accept_retry_stops_when_cancelled_during_backoff() {
    let source = AtomicUsize::new(0);
    let shutdown = CancellationToken::new();
    let on_error_shutdown = shutdown.clone();
    let reported = AtomicUsize::new(0);

    let accepted = accept_with_retry(&source, &always_emfile, &shutdown, &|_| {
        reported.fetch_add(1, Ordering::AcqRel);
        on_error_shutdown.cancel();
    })
    .await;

    assert_eq!(accepted, None);
    assert_eq!(reported.load(Ordering::Acquire), 1);
}

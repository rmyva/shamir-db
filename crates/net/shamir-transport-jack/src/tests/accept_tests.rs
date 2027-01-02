//! Regressions for retryable listener accept failures and request admission budgets.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio_util::sync::CancellationToken;

use super::integration_support::{
    auth_line, expect_continue_head, request_head, required_limits, signed_request, wall_seconds,
    Dispatch, PipeServer, TOOL_CALL,
};
use crate::server::accept_with_retry;
use crate::JackServerEvent;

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

#[tokio::test]
async fn rejected_body_budget_holds_exactly_four_mib_and_refuses_extra_heads() {
    let mut limits = required_limits();
    limits.max_body_bytes = 8 * 1024 * 1024;
    limits.max_buffered_bytes = 8 * 1024 * 1024;
    limits.max_buffered_bytes_per_address = Some(8 * 1024 * 1024);
    let server = PipeServer::new(limits, Dispatch::default());
    let auth = auth_line(&mcp_jack::encoding::encode_b64url(&[9; 32]), wall_seconds());
    let held_body = "x".repeat(4 * 1024 * 1024);
    let mut held = server.connect(1, 8192);
    held.send(expect_continue_head(&auth, &held_body)).await;
    held.continue_signal().await;

    // The rejected-body budget is full. Both declared and chunked requests are refused from
    // their heads, before either peer is asked to send body bytes.
    let mut declared = server.connect(2, 8192);
    let declared_head = expect_continue_head(&auth, "x");
    declared.send(declared_head).await;
    assert!(declared.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        declared.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );

    let mut chunked = server.connect(3, 8192);
    let chunked_head = request_head(
        "POST",
        &format!("{auth}Expect: 100-continue\r\nTransfer-Encoding: chunked\r\n"),
    );
    chunked.send(chunked_head).await;
    assert!(chunked.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        chunked.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
    assert_eq!(server.rejected_verification_checks(), 0);

    // Exact empty bodies must still reserve quota. Once the rejected budget is full, neither an
    // unknown key nor a valid signature from an inactive key may reach verification or auditing.
    let mut empty_unknown = server.connect(5, 8192);
    empty_unknown
        .send(request_head(
            "POST",
            &format!("{auth}Content-Length: 0\r\n"),
        ))
        .await;
    assert!(empty_unknown.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        empty_unknown.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
    server.set_active(false);
    let signed_empty = signed_request(&*server.signer, "");
    let mut inactive_empty = server.connect(6, 8192);
    inactive_empty.send(signed_empty).await;
    assert!(inactive_empty.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        inactive_empty.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
    assert_eq!(server.rejected_verification_checks(), 0);
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 0);
    server.set_active(true);

    let mut valid = server.connect(4, 8192);
    valid.send(signed_request(&*server.signer, TOOL_CALL)).await;
    assert!(valid.reply().await.starts_with("HTTP/1.1 200 "));
    assert_eq!(valid.end().await, [JackServerEvent::Served]);

    held.send(held_body).await;
    assert!(held.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(server.rejected_verification_checks(), 1);
    assert_eq!(
        held.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
}

#[tokio::test]
async fn chunked_rejected_body_reserves_buffer_growth_before_allocation() {
    let mut limits = required_limits();
    limits.max_body_bytes = 8 * 1024 * 1024;
    limits.max_buffered_bytes = 8 * 1024 * 1024;
    limits.max_buffered_bytes_per_address = Some(8 * 1024 * 1024);
    let server = PipeServer::new(limits, Dispatch::default());
    let auth = auth_line(&mcp_jack::encoding::encode_b64url(&[9; 32]), wall_seconds());

    // The initial 64 KiB reservation is filled, then one more byte forces the chunked buffer to
    // grow. Send another separate chunk through the small pipe so the server must process the
    // previous frame before this send returns. Keep the body open so both reservations stay held.
    let mut held = server.connect(1, 8192);
    held.send(request_head(
        "POST",
        &format!("{auth}Expect: 100-continue\r\nTransfer-Encoding: chunked\r\n"),
    ))
    .await;
    held.continue_signal().await;
    held.send(format!("10000\r\n{}\r\n1\r\nx\r\n", "x".repeat(64 * 1024)))
        .await;
    held.send(format!("4000\r\n{}\r\n", "x".repeat(16 * 1024)))
        .await;

    // This exact declaration fits beside the received payload alone, but not beside the 128 KiB
    // allocated chunk buffer; it is refused at the head without releasing its body.
    let mut competing = server.connect(2, 8192);
    let near_budget = "x".repeat(4 * 1024 * 1024 - 96 * 1024);
    competing
        .send(expect_continue_head(&auth, &near_budget))
        .await;
    assert!(competing.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        competing.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );

    held.shutdown.cancel();
    held.end().await;
}

#[tokio::test]
async fn one_rejected_body_slot_per_address_is_released_after_body_finishes() {
    let server = PipeServer::new(required_limits(), Dispatch::default());
    let auth = auth_line(&mcp_jack::encoding::encode_b64url(&[9; 32]), wall_seconds());
    let body = "x";

    let mut held = server.connect(1, 8192);
    held.send(expect_continue_head(&auth, body)).await;
    held.continue_signal().await;

    // The first rejected body holds this address's sole rejected-body slot, so another
    // rejected head from the same address is refused immediately without sending its body.
    let mut same_address = server.connect(1, 8192);
    same_address.send(expect_continue_head(&auth, body)).await;
    assert!(same_address.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        same_address.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );

    // A different address can still serve an ordinary valid request while the slot is held.
    let mut other_address = server.connect(2, 8192);
    other_address
        .send(signed_request(&*server.signer, TOOL_CALL))
        .await;
    assert!(other_address.reply().await.starts_with("HTTP/1.1 200 "));
    assert_eq!(other_address.end().await, [JackServerEvent::Served]);

    held.send(body).await;
    assert!(held.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        held.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );

    // Completing the first body returns the slot to its address.
    let mut reusable = server.connect(1, 8192);
    reusable.send(expect_continue_head(&auth, body)).await;
    reusable.continue_signal().await;
    reusable.send(body).await;
    assert!(reusable.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        reusable.end().await,
        [JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
}

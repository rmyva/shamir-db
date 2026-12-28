//! Total-lifetime expiry of wire cursors: a non-default
//! `security.cursors.max_lifetime_secs` configured on the handler must
//! reach the cursor created by the handler (`handlers.rs` applies it via
//! `Cursor::with_max_lifetime`) and expire the cursor, fetched or not.

use std::time::Duration;

use shamir_query_types::wire::DbResponse;

use crate::config::Config;
use crate::db_handler::config::CursorLimitsCap;

use super::super::common::*;

/// Configure a SHORT total lifetime (1 s, the config floor), create the
/// cursor THROUGH the wire handler, advance the clock past the lifetime
/// (test-clock sweep — no sleeping), and assert the next use of the cursor
/// is refused as expired.
///
/// Red-reason: before `with_max_lifetime(Duration::from_secs(
/// self.cursor_limits.max_lifetime_secs))` was applied at cursor creation,
/// `Cursor::new` left `max_lifetime` at `Duration::MAX` (unbounded), so the
/// lifetime edge could never fire: the sweep below would reap 0 and the
/// follow-up fetch would still return a page.
#[tokio::test]
async fn configured_max_lifetime_expires_cursor_created_through_handler() {
    let handler = build_handler_with_rows(
        3,
        CursorLimitsCap {
            max_cursors_per_session: 16,
            // Idle edge disabled: only the TOTAL-LIFETIME edge may expire
            // this cursor, isolating the `max_lifetime_secs` plumbing.
            idle_timeout_secs: u64::MAX,
            max_lifetime_secs: 1,
            max_cursor_page_size: u32::MAX,
        },
    )
    .await;
    let session = alice_session();

    let query = ordered_query(&handler, &["v"]).await;
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 1).await,
    )
    .await;
    let cursor_id = match resp {
        DbResponse::CursorPage { cursor_id, .. } => cursor_id,
        other => panic!("expected CursorPage, got {other:?}"),
    };

    // Test clock: jump 2 s past a 1 s total lifetime. Idle ttl stays MAX so
    // the sweep can ONLY reap through the lifetime edge.
    let registry = handler.cursor_registry();
    let reaped = registry.sweep_and_reap(
        std::time::Instant::now() + Duration::from_secs(2),
        Duration::MAX,
    );
    assert_eq!(reaped, 1, "cursor must be lifetime-expired at 1s");
    assert!(registry.is_empty());

    // The next use of that cursor reports the expired (not not-found) fault.
    let resp = send(&handler, &session, fetch_next_req(cursor_id, 1)).await;
    match resp {
        DbResponse::Error { fault } => {
            let (code, _) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "cursor_expired")
        }
        other => panic!("expected cursor_expired after lifetime expiry, got {other:?}"),
    }
}

/// Control of the neighbouring path: with the config left at the
/// effectively-unbounded test default, the same +2 s clock advance must NOT
/// reap the cursor and a fetch must still serve a page — proving the sweep
/// above expires through the configured lifetime, not through the idle edge
/// or the +2 s jump alone.
#[tokio::test]
async fn control_unlimited_lifetime_cursor_survives_same_clock_advance() {
    let handler = build_handler_with_rows(3, CursorLimitsCap::UNLIMITED).await;
    let session = alice_session();

    let query = ordered_query(&handler, &["v"]).await;
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 1).await,
    )
    .await;
    let cursor_id = match resp {
        DbResponse::CursorPage { cursor_id, .. } => cursor_id,
        other => panic!("expected CursorPage, got {other:?}"),
    };

    let registry = handler.cursor_registry();
    let reaped = registry.sweep_and_reap(
        std::time::Instant::now() + Duration::from_secs(2),
        Duration::MAX,
    );
    assert_eq!(reaped, 0, "unbounded lifetime must survive the +2s jump");

    let resp = send(&handler, &session, fetch_next_req(cursor_id, 1)).await;
    assert!(
        matches!(resp, DbResponse::CursorPage { .. }),
        "unbounded-lifetime cursor must still fetch, got {resp:?}"
    );
}

const EXAMPLE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../deploy/server.example.ktav"
));

/// End-to-end through the REAL config surface: parse a ktav document that
/// sets `security.cursors.max_lifetime_secs` to the config floor (1), pin
/// both the serde field path and the documented default (600 when omitted),
/// then map it through the shared `From<&CursorLimitsConfig>` impl used by
/// `CursorLimitsCap` and drive the PARSED value through the wire handler to
/// a sweep-expired cursor.
///
/// Red-reason: if the serde field is renamed or the key stops parsing, the
/// value silently falls back to the 600 s default and the cap built below
/// carries 600 — the +2 s sweep would reap 0 and this assertion (like the
/// first test's `reaped == 1`) would fail. If the shared `From` mapping drops
/// a field, the assertions below against the expected literals catch the gap.
#[tokio::test]
async fn parsed_ktav_max_lifetime_reaches_handler_and_expires_cursor() {
    // Chain link 1 — parse: the example omits the key, so it must resolve to
    // the documented 600 s default; injecting an explicit floor value must
    // parse verbatim through the `security.cursors` section deserializer.
    let base: Config = ktav::from_str(EXAMPLE).unwrap();
    assert!(
        !EXAMPLE.contains("max_lifetime_secs"),
        "example is expected to omit the key; update this test if it ever sets it"
    );
    assert_eq!(base.security.cursors.max_lifetime_secs, 600);
    let text = EXAMPLE.replacen(
        "security: {",
        // NOTE: no trailing comma — the injected `cursors` entry is a BLOCK
        // entry whose value is an inline compound; ktav rejects any
        // non-whitespace content after the inline `}` (MalformedInlineCompound).
        "security: {\n    cursors: { max_lifetime_secs: 1 }",
        1,
    );
    assert_ne!(text, EXAMPLE, "the security injection point must exist");
    let config: Config = ktav::from_str(&text).unwrap();
    assert_eq!(config.security.cursors.max_lifetime_secs, 1);
    config.validate().unwrap();

    // Chain link 2 — mapping: the same production `From<&CursorLimitsConfig>`
    // impl that `server_launcher/launch.rs` uses, built from the PARSED
    // config (not hand-written literals) and checked against the expected
    // literal.
    let cap = CursorLimitsCap::from(&config.security.cursors);
    assert_eq!(cap.max_lifetime_secs, 1);
    assert_eq!(cap.max_cursors_per_session, 16);
    assert_eq!(cap.idle_timeout_secs, 60);
    assert_eq!(cap.max_cursor_page_size, 10_000);

    // Chain link 3 — handler: the same expiry as the first test, but with
    // the cap that came from the parsed document. Idle edge disabled so the
    // sweep can ONLY reap through the lifetime edge.
    let handler = build_handler_with_rows(3, cap).await;
    let session = alice_session();

    let query = ordered_query(&handler, &["v"]).await;
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 1).await,
    )
    .await;
    let cursor_id = match resp {
        DbResponse::CursorPage { cursor_id, .. } => cursor_id,
        other => panic!("expected CursorPage, got {other:?}"),
    };

    let registry = handler.cursor_registry();
    let reaped = registry.sweep_and_reap(
        std::time::Instant::now() + Duration::from_secs(2),
        Duration::MAX,
    );
    assert_eq!(reaped, 1, "parsed 1s lifetime must expire the cursor");

    let resp = send(&handler, &session, fetch_next_req(cursor_id, 1)).await;
    match resp {
        DbResponse::Error { fault } => {
            let (code, _) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "cursor_expired")
        }
        other => panic!("expected cursor_expired after lifetime expiry, got {other:?}"),
    }
}

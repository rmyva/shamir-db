//! S8 end-to-end leg: the Rust client's ID 8 expected-slot reader
//! (`Client::replication_status`) decodes what the real PRODUCER emits —
//! over the same loopback TCP listener, once on a numeric connection
//! (typed reply-record ID 8) and once on a named connection (the legacy
//! Direct record) — and the two decoded envelopes are equal. One paused
//! subscription whose profile stream points at a repo that does NOT
//! resolve locally yields the catalogue-fallback row variant, so BOTH the
//! empty-catalogue form and the fallback row selection are covered without
//! a peer database.

use std::time::Duration;

use shamir_client::{BodyCodec, Client};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{paused_subscription, repl_scope, replication_profile};
use shamir_query_types::admin::{ReplDirection, ReplMode, SeedStatusRow};
use shamir_test_diag::FlakeGuard;

use crate::common::{boot, options};

/// Bound for every await in this module.
const AWAIT: Duration = Duration::from_secs(60);

async fn close(client: Client, guard: &FlakeGuard, phase: &str) {
    guard.mark(phase);
    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("client close timeout");
}

/// `replication subscriptions` on one client, with the op built by the
/// query builder (the shell builds the SAME op through the same builder).
async fn status(
    client: &Client,
    db: &str,
    alias: &str,
) -> shamir_query_types::admin::SeedSubscriptionLiveStatus {
    tokio::time::timeout(AWAIT, client.replication_status(db, alias))
        .await
        .unwrap_or_else(|error| panic!("step replication_status[{alias}]: timeout: {error:?}"))
        .unwrap_or_else(|error| panic!("step replication_status[{alias}]: slot reader: {error:?}"))
}

/// Execute one single-op builder batch with a named step prefix on every
/// failure, so the CI log names its cause alone.
async fn run_step(client: &Client, db: &str, step: &str, op: shamir_query_types::batch::BatchOp) {
    let mut batch = Batch::new();
    // Request ids are u64 presentation correlation (FK1 row 7); the step
    // name stays in the panic messages, so a fixed id is fine here.
    batch.id(0);
    batch.op("mk", op);
    tokio::time::timeout(AWAIT, client.execute(db, batch.build()))
        .await
        .unwrap_or_else(|error| panic!("step {step}: timeout: {error:?}"))
        .unwrap_or_else(|error| panic!("step {step}: execute: {error:?}"));
}

/// Create the paused subscription of the fallback scenario, the way the
/// seed-recovery harness does: the profile must RESOLVE at creation (a
/// missing profile is the `seed_wrong_scope` refusal — the exact failure
/// this leg's first CI round hit), so the profile EXISTS; its single Pull
/// stream points at `nowhere` in the SAME database — a repo that never
/// resolves locally — so the status producer skips the stream and takes
/// the catalogue-fallback branch (the read-back record row).
async fn create_fallback_subscription(client: &Client, db: &str, guard: &FlakeGuard) {
    run_step(
        client,
        db,
        "create-profile",
        replication_profile("fallback-prof")
            .stream(
                repl_scope(db).repo("nowhere").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            )
            .into(),
    )
    .await;
    run_step(
        client,
        db,
        "create-subscription",
        paused_subscription("sub", "peer", "pub", "fallback-prof"),
    )
    .await;
    guard.mark("profile + subscription created");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replication_status_slot_decodes_numeric_and_named_producer_output() {
    let guard = FlakeGuard::new("s8 replication status producer->reader leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let numeric = tokio::time::timeout(
        AWAIT,
        Client::connect_plain_with_body_codec(
            options(matrix.plain).with_body_codec(BodyCodec::Numeric),
        ),
    )
    .await
    .expect("step connect numeric: timeout")
    .expect("step connect numeric: connect");
    let named = tokio::time::timeout(AWAIT, Client::connect_plain(options(matrix.plain)))
        .await
        .expect("step connect named: timeout")
        .expect("step connect named: connect");
    guard.mark("clients connected");

    // DDL through the fixture's shared setup helper (db + repo + table).
    tokio::time::timeout(
        AWAIT,
        crate::common::create_db_and_items(&numeric, "status_db"),
    )
    .await
    .expect("step ddl: timeout");
    guard.mark("ddl done");

    // EMPTY catalogue: both codecs decode the same empty envelope.
    let numeric_empty = status(&numeric, "status_db", "num").await;
    let named_empty = status(&named, "status_db", "named").await;
    guard.mark("empty status decoded both codecs");
    assert!(
        numeric_empty.subscriptions.is_empty(),
        "the empty catalogue is the legitimate empty status: {numeric_empty:?}"
    );
    assert_eq!(
        numeric_empty, named_empty,
        "numeric and named produce the same empty envelope"
    );

    // FALLBACK row: profile resolves, its repo does not resolve locally.
    create_fallback_subscription(&named, "status_db", &guard).await;
    let numeric_one = status(&numeric, "status_db", "num").await;
    let named_one = status(&named, "status_db", "named").await;
    guard.mark("fallback status decoded both codecs");
    assert_eq!(
        numeric_one, named_one,
        "numeric and named produce the same fallback envelope"
    );
    assert_eq!(
        numeric_one.subscriptions.len(),
        1,
        "one subscription row: {numeric_one:?}"
    );
    let [SeedStatusRow::Catalogue(fallback)] = &numeric_one.subscriptions[..] else {
        panic!("an unresolvable repo stream takes the catalogue fallback variant: {numeric_one:?}");
    };
    assert_eq!(
        fallback.get("name").and_then(|value| value.as_str()),
        Some("sub"),
        "the fallback row carries the read-back record: {numeric_one:?}"
    );

    close(numeric, &guard, "closing numeric client").await;
    close(named, &guard, "closing named client").await;
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("step shutdown: timeout");
    guard.mark("shutdown done");
}

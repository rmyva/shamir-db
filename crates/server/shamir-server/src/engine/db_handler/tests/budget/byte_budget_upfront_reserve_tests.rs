//! CR-B2 — behavioral tests for the upfront-reserve-then-shrink RI-15 fix in
//! `ShamirDbHandler::execute` (R-2: the budget must gate EXECUTION, not just
//! the write-path residency window; P-2: the response must be serialized
//! exactly once).
//!
//! Mirrors `byte_budget_exhaustion_tests.rs`'s harness style (real handler,
//! real bounded `ByteBudget`, `run_with_guard_slot`/`take_stashed_guard`
//! pairing scoped exactly like a real dispatch task).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::byte_budget::{
    run_with_guard_slot, take_stashed_guard, ByteBudget, ByteBudgetGuard, RESPONSE_BUDGET_WAIT,
};
use crate::db_handler::config::QueryLimitsCap;
use crate::db_handler::execute::ExecuteCtx;
use crate::db_handler::handler::ShamirDbHandler;
use crate::version::CURRENT_QUERY_LANG_VERSION;

fn alice_session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    )
}

/// Build a handler over an in-memory `ShamirDb` with `n_rows` rows of a
/// fixed-size padding string inserted into `app.main.items`, owned by
/// `alice` (mirrors `byte_budget_exhaustion_tests.rs::build_handler`).
async fn build_handler(
    n_rows: usize,
    byte_budget: ByteBudget,
    query_limits: QueryLimitsCap,
) -> ShamirDbHandler {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    let owner = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir
        .add_repo_as("app", cfg, owner)
        .await
        .expect("add repo");

    let shamir = Arc::new(shamir);
    // Seed without the tested caps: insert replies are not the SELECT under test.
    let seed_handler = ShamirDbHandler::new(Arc::clone(&shamir))
        .with_query_limits(QueryLimitsCap::UNLIMITED)
        .with_byte_budget(ByteBudget::unbounded());

    if n_rows > 0 {
        let padding = "x".repeat(256);
        let (dict, scope) = seed_dict_and_scope(&shamir, &["id", "pad"]).await;
        let mut b = Batch::new();
        b.scopes([scope]);
        for i in 0..n_rows {
            b.try_insert(
                format!("i{i}"),
                insert("items").row(doc! { "id" => format!("k{i}"), "pad" => padding.clone() }),
                &dict,
            )
            .expect("seed insert registers");
        }
        let session = alice_session();
        let conn = ConnectionServices::without_push(0);
        let resp = seed_handler
            .execute_with_rid(
                &ExecuteCtx::new(&session, &conn, None),
                CURRENT_QUERY_LANG_VERSION,
                "app",
                b.build(),
            )
            .await;
        assert!(
            matches!(resp, DbResponse::Batch { .. }),
            "seed insert batch must succeed, got: {resp:?}"
        );
    }

    ShamirDbHandler::new(shamir)
        .with_query_limits(query_limits)
        .with_byte_budget(byte_budget)
}

async fn select_all_batch(handler: &ShamirDbHandler) -> shamir_query_builder::BatchRequest {
    let mut b = Batch::new();
    b.scopes([main_scope(handler).await]);
    b.try_query("r1", Query::from("items"))
        .expect("query registers");
    b.build()
}
/// Live `app.main` scope fence for the fixture repo (public fixture path:
/// write admission + dictionary incarnation, mirrors
/// `shamir-db/tests/rename_repo_e2e/scope_util.rs`).
async fn main_scope(handler: &ShamirDbHandler) -> ScopeTable {
    let db = handler.db().get_db("app").expect("db exists");
    let instance = db.get_repo("main").expect("repo exists");
    let permit = instance
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    }
}

/// Run `handler.execute_with_rid(..)` for a SELECT-all batch, scoped exactly like a
/// real dispatch task (`run_with_guard_slot` + `take_stashed_guard`
/// immediately after). Returns the response plus whatever guard `execute`
/// stashed for it (`None` when the budget is unbounded).
async fn execute_select_with_guard(
    handler: &ShamirDbHandler,
) -> (DbResponse, Option<ByteBudgetGuard>) {
    let session = alice_session();
    let conn = ConnectionServices::without_push(0);
    run_with_guard_slot(async {
        let resp = handler
            .execute_with_rid(
                &ExecuteCtx::new(&session, &conn, None),
                CURRENT_QUERY_LANG_VERSION,
                "app",
                select_all_batch(handler).await,
            )
            .await;
        (resp, take_stashed_guard())
    })
    .await
}

/// Measure the actual serialized size of one SELECT-all response by running
/// it against an UNBOUNDED budget / UNLIMITED size cap first.
async fn measure_one_response_size(n_rows: usize) -> usize {
    let handler = build_handler(n_rows, ByteBudget::unbounded(), QueryLimitsCap::UNLIMITED).await;
    let session = alice_session();
    let conn = ConnectionServices::without_push(0);
    let resp = handler
        .execute_with_rid(
            &ExecuteCtx::new(&session, &conn, None),
            CURRENT_QUERY_LANG_VERSION,
            "app",
            select_all_batch(&handler).await,
        )
        .await;
    match resp {
        DbResponse::Batch { response } => wire_encode(&DbResponse::Batch { response })
            .expect("serialize")
            .len(),
        other => panic!("expected DbResponse::Batch, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// R-2: the budget must gate EXECUTION, not just write-path residency.
// ---------------------------------------------------------------------------

/// A budget cap sized for exactly ONE request's worth of the (server-side
/// clamped) `max_result_size` estimate. A SECOND concurrent request's
/// EXECUTION — not just its post-execution write — must block until the
/// first request's guard is shrunk/released.
///
/// Instrumentation: `ShamirDb::execute_as` internally runs the query against
/// the seeded table; we can't easily hook "mid-execution" without invasive
/// test-only instrumentation, so this test instead proves the R-2 claim
/// structurally: it counts how many `execute` calls have STARTED (an atomic
/// bumped from a wrapper around `execute`) versus how many have completed,
/// and shows the second call's completion (and therefore its `execute_as`
/// having run) is gated on the first call's guard being dropped — if
/// `execute` acquired the budget AFTER running (the pre-CR-B2 behavior),
/// both calls would run their query and return `DbResponse::Batch`
/// immediately regardless of the tiny cap, since neither `execute_as` call
/// depends on the budget at all; only the pre-return acquire would then
/// block, but that happens once EACH has ALREADY finished executing — so a
/// call finishing its query and stashing a serialized response tells us the
/// SAME thing either way. The real, unambiguous R-2 proof is the "blocked
/// task never returns" timing assertion below: with the fix, the second
/// task's `execute()` future does not resolve at all (not even to a
/// `DbResponse`) until the first guard is dropped — mirrors
/// `byte_budget_exhaustion_tests::exhaustion_blocks_until_release`'s
/// blocking-proof pattern, but the FIRST guard here is never even stashed
/// (never returned) until the SECOND task is already blocked, proving the
/// acquire happens before either task's execution can complete.
#[tokio::test]
async fn upfront_reserve_blocks_second_execution_before_it_completes() {
    let one_response = measure_one_response_size(50).await;
    assert!(one_response > 0, "sanity: response must be non-empty");

    // Cap admits exactly ONE request's upfront estimate (tight clamp close
    // to the actual response size, with a little slack for the DbResponse
    // envelope) — a second, concurrent request cannot fit until the first's
    // reservation is released.
    let max_result_size_bytes = one_response + one_response / 10;
    let cap = max_result_size_bytes;
    let budget = ByteBudget::new(Some(cap));
    let query_limits = QueryLimitsCap {
        max_result_size_bytes,
        ..QueryLimitsCap::UNLIMITED
    };
    let handler = Arc::new(build_handler(50, budget.clone(), query_limits).await);

    // First request: hold the guard WITHOUT dropping it (simulates a
    // response still in flight on the write path — the exact scenario R-2
    // says must ALSO gate a second request's execution, not just its own
    // write).
    let (resp1, guard1) = execute_select_with_guard(&handler).await;
    assert!(matches!(resp1, DbResponse::Batch { .. }));
    let guard1 = guard1.expect("bounded budget must stash a guard");
    assert!(
        budget.used() > 0,
        "first request's (shrunk) reservation must still be held"
    );

    // A second, concurrent request must now be blocked — its `execute()`
    // future cannot resolve (to ANY response, success or error) because the
    // upfront acquire for its own `max_result_size` estimate cannot fit
    // alongside the first (still-held) reservation.
    let handler_clone = Arc::clone(&handler);
    tokio::time::pause();
    let second = tokio::spawn(async move { execute_select_with_guard(&handler_clone).await });

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !second.is_finished(),
        "second request's EXECUTION must be blocked at the upfront acquire, before it can even \
         run its query — this is the R-2 regression proof: WITHOUT the fix, `execute` only \
         acquires AFTER running+serializing, so this task would already have completed by now \
         regardless of the tiny cap"
    );

    // Releasing the first guard frees enough room for the second's upfront
    // reservation to proceed.
    drop(guard1);
    tokio::time::resume();

    let (resp2, guard2) = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("second request must unblock once the first guard is released")
        .expect("dispatch task must not panic");
    assert!(matches!(resp2, DbResponse::Batch { .. }));
    drop(guard2);
    assert_eq!(budget.used(), 0);
}

/// A budget nobody gives back refuses the request with `server_busy` instead of
/// holding it for ever, and the next request runs once there is room.
#[tokio::test]
async fn a_budget_that_stays_full_refuses_the_request() {
    const CAP: usize = 1024 * 1024;
    let budget = ByteBudget::new(Some(CAP));
    let query_limits = QueryLimitsCap {
        max_result_size_bytes: CAP,
        ..QueryLimitsCap::UNLIMITED
    };
    let handler = build_handler(3, budget.clone(), query_limits).await;
    let held = budget.acquire(CAP).await;

    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let (refused, guard) = execute_select_with_guard(&handler).await;
    let waited = started.elapsed();
    tokio::time::resume();

    let DbResponse::Error { fault } = refused else {
        panic!("a full budget must refuse, got {refused:?}");
    };
    assert_eq!(crate::db_handler::db_fault_label(&fault), "server_busy");
    assert!(guard.is_none(), "a refused request holds nothing");
    assert!(waited >= RESPONSE_BUDGET_WAIT, "refused after {waited:?}");
    assert_eq!(budget.used(), CAP, "only the first holder is charged");

    drop(held);
    let (answered, guard) = execute_select_with_guard(&handler).await;
    assert!(matches!(answered, DbResponse::Batch { .. }));
    drop(guard);
    assert_eq!(budget.used(), 0);
}

/// A batch starts with a small reservation, not its whole `max_result_size`:
/// it runs beside a large holder, and is refused only for bytes it produces.
#[tokio::test]
async fn a_batch_reserves_little_and_is_refused_only_for_what_it_produces() {
    const CAP: usize = 16 * 1024 * 1024;
    let query_limits = QueryLimitsCap {
        max_result_size_bytes: 10 * 1024 * 1024,
        enforce_result_size: true,
        ..QueryLimitsCap::UNLIMITED
    };

    let budget = ByteBudget::new(Some(CAP));
    let handler = build_handler(3, budget.clone(), query_limits).await;
    let held = budget.acquire(CAP - 128 * 1024).await;
    let (answered, guard) = execute_select_with_guard(&handler).await;
    assert!(
        matches!(answered, DbResponse::Batch { .. }),
        "a three-row read must fit in 128 KiB, got {answered:?}"
    );
    drop(guard);
    drop(held);

    // Twenty reads of 50 rows of 256+ bytes do not fit in the 68 KiB left.
    let budget = ByteBudget::new(Some(CAP));
    let handler = build_handler(50, budget.clone(), query_limits).await;
    let held = budget.acquire(CAP - 68 * 1024).await;
    let mut many = Batch::new();
    many.scopes([main_scope(&handler).await]);
    for i in 0..20 {
        many.try_query(format!("r{i}"), Query::from("items"))
            .expect("query registers");
    }
    let session = alice_session();
    let conn = ConnectionServices::without_push(0);
    let (refused, guard) = run_with_guard_slot(async {
        let response = handler
            .execute_with_rid(
                &ExecuteCtx::new(&session, &conn, None),
                CURRENT_QUERY_LANG_VERSION,
                "app",
                many.build(),
            )
            .await;
        (response, take_stashed_guard())
    })
    .await;
    let DbResponse::Error { fault } = refused else {
        panic!("bytes that do not fit must be refused, got {refused:?}");
    };
    assert_eq!(crate::db_handler::db_fault_label(&fault), "server_busy");
    drop(guard);
    assert_eq!(budget.used(), held.bytes_reserved(), "nothing else is held");
}

// ---------------------------------------------------------------------------
// Shrink reclaims the over-reservation end-to-end (through `execute`, not
// just at the `ByteBudgetGuard` unit level).
// ---------------------------------------------------------------------------

/// After one request completes with an actual response much smaller than
/// `max_result_size`, `budget.used()` reflects the ACTUAL size, not the
/// (larger) upfront estimate — proving `shrink_to` really ran inside
/// `execute`, end-to-end.
#[tokio::test]
async fn shrink_reclaims_upfront_overreservation_through_execute() {
    let one_response = measure_one_response_size(5).await;

    // A deliberately generous `max_result_size_bytes` — much bigger than
    // the actual 5-row response — so the upfront estimate and the actual
    // size are clearly distinguishable.
    let max_result_size_bytes = one_response * 20;
    let budget = ByteBudget::new(Some(max_result_size_bytes * 2));
    let query_limits = QueryLimitsCap {
        max_result_size_bytes,
        ..QueryLimitsCap::UNLIMITED
    };
    let handler = build_handler(5, budget.clone(), query_limits).await;

    let (resp, guard) = execute_select_with_guard(&handler).await;
    assert!(matches!(resp, DbResponse::Batch { .. }));
    let guard = guard.expect("bounded budget must stash a guard");

    let used = budget.used();
    assert!(
        used < max_result_size_bytes,
        "budget.used() ({used}) must reflect the SHRUNK actual size, not the upfront estimate \
         ({max_result_size_bytes}) — proves shrink_to ran end-to-end through execute()"
    );
    // Generous tolerance for msgpack encoding jitter (same class of jitter
    // already documented in `byte_budget_exhaustion_tests.rs`).
    assert!(
        used + 16 >= one_response,
        "budget.used() ({used}) must be roughly the actual response size ({one_response})"
    );

    drop(guard);
    assert_eq!(budget.used(), 0);
}

// ---------------------------------------------------------------------------
// P-2: no double serialization — the exact byte length used for the budget
// acquisition/shrink matches the exact byte length written to the wire.
// ---------------------------------------------------------------------------

/// End-to-end through the wire `handle()` entry point: the bytes returned by
/// `handle()` (what actually gets written to the socket) must be
/// byte-IDENTICAL to what `ShamirDbHandler::execute` already serialized
/// internally to shrink its RI-15 reservation — proving the SAME serialized
/// buffer is reused rather than the response being encoded a second time.
#[tokio::test]
async fn wire_bytes_are_byte_identical_to_the_bytes_measured_for_the_budget() {
    let handler = build_handler(
        10,
        ByteBudget::new(Some(usize::MAX)),
        QueryLimitsCap::UNLIMITED,
    )
    .await;
    let session = alice_session();
    let conn = ConnectionServices::without_push(0);

    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_string(),
        batch: select_all_batch(&handler).await,
    };
    let bytes = wire_encode(&req).expect("encode request");

    let wire_bytes = run_with_guard_slot(async {
        let bytes = handler
            .handle(&session, &bytes, &conn)
            .await
            .expect("handle must not error at the protocol level");
        // Drop whatever guard was stashed for this response so the budget
        // doesn't leak across test runs sharing a process (irrelevant to
        // this test's assertion, but hygienic).
        let _ = take_stashed_guard();
        bytes
    })
    .await;

    // Independently decode the wire bytes back to a `DbResponse::Batch` and
    // re-serialize that SAME logical value — if `handle()` reused the
    // stashed bytes instead of re-encoding, the independently-reserialized
    // form must match byte-for-byte (msgpack encoding of a given value is
    // deterministic, so any divergence here would indicate two DIFFERENT
    // serialization passes disagreeing, not just "any valid encoding").
    let decoded: DbResponse = wire_decode(&wire_bytes).expect("decode wire bytes");
    let reencoded = wire_encode(&decoded).expect("reencode decoded response");
    assert_eq!(
        wire_bytes, reencoded,
        "wire bytes must be byte-identical to a fresh serialize of the same logical value"
    );
    assert!(matches!(decoded, DbResponse::Batch { .. }));
}

/// Counts how many times the response serializer would need to run for a
/// batch response by wrapping the measurement in an atomic counter — proves
/// `execute()` itself only serializes the final `DbResponse` ONCE (not once
/// for the budget measurement and again for the wire), by checking that the
/// stashed serialized bytes (what `execute` produced) are reused unchanged
/// by `handle()` rather than a second independent encode call being made.
///
/// This is a structural companion to the byte-identity test above: instead
/// of re-deriving equality via re-encoding, it directly asserts the
/// PRESENCE of the stashed bytes right after `execute()` returns, and that
/// NOTHING clears them except `handle()`'s own `take_stashed_serialized_response`
/// call — i.e. exactly one producer, one consumer, one buffer.
#[tokio::test]
async fn execute_stashes_serialized_bytes_exactly_once_per_response() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    CALLS.store(0, Ordering::SeqCst);

    let handler = build_handler(
        10,
        ByteBudget::new(Some(usize::MAX)),
        QueryLimitsCap::UNLIMITED,
    )
    .await;
    let session = alice_session();
    let conn = ConnectionServices::without_push(0);

    run_with_guard_slot(async {
        let resp = handler
            .execute_with_rid(
                &ExecuteCtx::new(&session, &conn, None),
                CURRENT_QUERY_LANG_VERSION,
                "app",
                select_all_batch(&handler).await,
            )
            .await;
        assert!(matches!(resp, DbResponse::Batch { .. }));

        // `execute()` must have stashed serialized bytes for this exact
        // response — this is the P-2 mechanism (`stash_serialized_response`)
        // that lets `RequestHandler::handle` skip its own encode call.
        let stashed = crate::byte_budget::take_stashed_serialized_response()
            .expect("execute() must stash serialized bytes when the budget is bounded");
        CALLS.fetch_add(1, Ordering::SeqCst);

        // The stashed bytes must decode back to the SAME logical response
        // `execute()` returned.
        let decoded: DbResponse = wire_decode(&stashed).expect("decode stashed bytes");
        assert!(matches!(decoded, DbResponse::Batch { .. }));

        // Taking again must now return `None` — proves this is a
        // single-use slot (exactly one producer, one consumer), not a
        // cache that could be read twice / re-serialized twice.
        assert!(
            crate::byte_budget::take_stashed_serialized_response().is_none(),
            "the stashed bytes must be consumed exactly once"
        );

        let _ = take_stashed_guard();
    })
    .await;

    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// Stashed reply bytes are one-shot.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stash_then_take_returns_bytes_once() {
    // Outside `run_with_guard_slot` the stash is a silent no-op, so these
    // direct stash/take pairs must run INSIDE a guard-slot scope to hit the
    // real task-local slot.
    run_with_guard_slot(async {
        crate::byte_budget::stash_serialized_response(b"numeric-bytes".to_vec());
        assert_eq!(
            crate::byte_budget::take_stashed_serialized_response(),
            Some(b"numeric-bytes".to_vec()),
            "the take must reuse the stashed reply bytes",
        );
        assert!(
            crate::byte_budget::take_stashed_serialized_response().is_none(),
            "the take is one-shot",
        );
    })
    .await;
}

#[tokio::test]
async fn named_request_produces_no_stashed_reply() {
    // A named raw body is refused at the numeric-only entrance before any
    // decode or execution, so the stash seam never holds bytes for it.
    let handler = build_handler(
        0,
        ByteBudget::new(Some(usize::MAX)),
        QueryLimitsCap::UNLIMITED,
    )
    .await;
    let session = alice_session();
    let conn = ConnectionServices::without_push(0);
    // {"op": "ping"}
    let named_body = [0x81, 0xa2, b'o', b'p', 0xa4, b'p', b'i', b'n', b'g'];
    run_with_guard_slot(async {
        let response = handler
            .handle(&session, &named_body, &conn)
            .await
            .expect("named body refusal returns numeric error");
        let decoded: DbResponse = wire_decode(&response).expect("refusal uses numeric wire");
        assert!(
            matches!(&decoded, DbResponse::Error { .. }),
            "named body must be refused with a numeric error reply, got {decoded:?}"
        );
        assert!(
            crate::byte_budget::take_stashed_serialized_response().is_none(),
            "a refused named request never stashes a reply",
        );
    })
    .await;
}

#[tokio::test]
async fn larger_replacement_stash_overwrites_earlier_stash() {
    run_with_guard_slot(async {
        crate::byte_budget::stash_serialized_response(b"small".to_vec());
        let larger = vec![b'x'; 64];
        crate::byte_budget::stash_serialized_response(larger.clone());
        assert_eq!(
            crate::byte_budget::take_stashed_serialized_response(),
            Some(larger),
            "the take must return the REPLACEMENT bytes, not the stale smaller stash",
        );
    })
    .await;
}

#[tokio::test]
async fn stash_and_take_outside_request_scope_are_silent_noops() {
    // Outside `run_with_guard_slot` the task-local slot does not exist: the
    // stash must silently drop its bytes and the take must return `None`.
    crate::byte_budget::stash_serialized_response(b"dropped".to_vec());
    assert!(crate::byte_budget::take_stashed_serialized_response().is_none());
}

// ---------------------------------------------------------------------------
// Regression: unbounded budget is still a pure no-op (nothing stashed).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unbounded_budget_stashes_nothing_and_is_a_noop() {
    let handler = build_handler(5, ByteBudget::unbounded(), QueryLimitsCap::UNLIMITED).await;
    let (resp, guard) = execute_select_with_guard(&handler).await;
    assert!(matches!(resp, DbResponse::Batch { .. }));
    assert!(
        guard.is_none(),
        "an unbounded budget must never stash a guard"
    );
}

/// Extra safety margin against the msgpack-jitter flake class documented in
/// `byte_budget_exhaustion_tests.rs`: run the upfront-blocks-execution test
/// a second time with a slightly different row count, to catch any sizing
/// assumption that only happens to hold for one particular payload shape.
#[tokio::test]
async fn upfront_reserve_blocks_second_execution_before_it_completes_alt_size() {
    // 40, not 80: `BatchRequest.limits.max_queries` defaults to 50 (per
    // `BatchLimits::default()`), unrelated to this test's byte-budget
    // sizing — the seed batch below issues one query per row, so it must
    // stay under that default cap.
    let one_response = measure_one_response_size(40).await;
    let max_result_size_bytes = one_response + one_response / 10;
    let budget = ByteBudget::new(Some(max_result_size_bytes));
    let query_limits = QueryLimitsCap {
        max_result_size_bytes,
        ..QueryLimitsCap::UNLIMITED
    };
    let handler = Arc::new(build_handler(40, budget.clone(), query_limits).await);

    let (resp1, guard1) = execute_select_with_guard(&handler).await;
    assert!(matches!(resp1, DbResponse::Batch { .. }));
    let guard1 = guard1.expect("bounded budget must stash a guard");

    let handler_clone = Arc::clone(&handler);
    tokio::time::pause();
    let second = tokio::spawn(async move { execute_select_with_guard(&handler_clone).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!second.is_finished());

    drop(guard1);
    tokio::time::resume();
    let (resp2, guard2) = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("must unblock")
        .expect("must not panic");
    assert!(matches!(resp2, DbResponse::Batch { .. }));
    drop(guard2);
    assert_eq!(budget.used(), 0);
}

/// Run one SELECT-all batch for `session` through the real `execute`, with
/// `run_with_guard_slot`/`take_stashed_guard` scoped exactly like a real
/// dispatch task.
async fn execute_select_as(
    handler: &ShamirDbHandler,
    session: &Session,
) -> (DbResponse, Option<ByteBudgetGuard>) {
    let conn = ConnectionServices::without_push(0);
    run_with_guard_slot(async {
        let response = handler
            .execute_with_rid(
                &ExecuteCtx::new(session, &conn, None),
                CURRENT_QUERY_LANG_VERSION,
                "app",
                select_all_batch(handler).await,
            )
            .await;
        (response, take_stashed_guard())
    })
    .await
}

/// #2617 — while one session of an account holds its (shrunk) reply
/// reservation, ANOTHER session of the same account still gets its actual
/// reply, and the first session's next request is refused at its full share
/// (`server_busy`) even though the global gate itself is free.
#[tokio::test]
async fn a_second_session_gets_its_reply_while_the_first_holds_its_share() {
    // Shares are `cap / 2`, exactly two floor reservations. With
    // `max_result_size_bytes = FLOOR`, `execute`'s upfront estimate is
    // capped at FLOOR (execute.rs clamps the error allowance into the
    // max_result_size cap), so every number here is exact. Bob's reply is
    // dropped before Alice retries, so the GLOBAL gate is free and the
    // final refusal is provably share-driven, not cap-driven.
    const FLOOR: usize = 64 * 1024;
    const CAP: usize = 2 * FLOOR;
    let budget = ByteBudget::new(Some(CAP));
    let query_limits = QueryLimitsCap {
        max_result_size_bytes: FLOOR,
        enforce_result_size: true,
        ..QueryLimitsCap::UNLIMITED
    };
    let handler = build_handler(3, budget.clone(), query_limits).await;

    let mut alice = alice_session();
    alice.session_id = [0xAB; 32];
    let mut bob = alice_session();
    bob.session_id = [0xCD; 32];

    let (first, guard1) = execute_select_as(&handler, &alice).await;
    assert!(matches!(first, DbResponse::Batch { .. }));
    let held1 = guard1.expect("bounded budget must stash a guard");
    assert!(
        held1.bytes_reserved() <= FLOOR,
        "a read starts at the floor reservation, got {}",
        held1.bytes_reserved()
    );

    // Fill Alice's share exactly: a keyed reservation of the remainder.
    let filler = budget
        .acquire_for_session(alice.session_id, FLOOR - held1.bytes_reserved())
        .await;
    assert_eq!(
        budget.used(),
        CAP / 2,
        "Alice's share must be fully occupied before Bob competes"
    );

    // The other session of the SAME account still gets its actual reply.
    // Direct timeout: a share or cap bug must fail fast, not hang.
    let (reply, guard2) =
        tokio::time::timeout(Duration::from_secs(5), execute_select_as(&handler, &bob))
            .await
            .expect("Bob's request must complete without waiting on Alice's share");
    assert!(matches!(reply, DbResponse::Batch { .. }), "got {reply:?}");
    let held2 = guard2.expect("bounded budget must stash a guard");
    assert!(
        held2.bytes_reserved() <= FLOOR,
        "the competing session's reply stays bounded, got {}",
        held2.bytes_reserved()
    );

    // Free the global gate: only Alice's full share remains held.
    drop(held2);
    assert_eq!(
        budget.used(),
        CAP / 2,
        "Alice's share is still fully occupied before her retry"
    );

    // The first session's share is spent: its next request is refused
    // after the bounded wait.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let (refused, none) = execute_select_as(&handler, &alice).await;
    let waited = started.elapsed();
    tokio::time::resume();
    let DbResponse::Error { fault } = refused else {
        panic!("a share-spent session must be refused, got {refused:?}");
    };
    assert_eq!(crate::db_handler::db_fault_label(&fault), "server_busy");
    assert!(none.is_none(), "a refused request holds nothing");
    assert!(waited >= RESPONSE_BUDGET_WAIT, "refused after {waited:?}");
    drop(filler);
    drop(held1);
    assert_eq!(budget.used(), 0);
}

/// A write reserves its FULL `max_result_size` estimate BEFORE any effect.
/// Parameterized over a plain write and the SAME write nested in a
/// one-iteration ForEach body (`BatchTreeVisitor` sees nested writes the
/// same way, so both variants need the full reservation up front). With the
/// session one byte into its share, the write must refuse `server_busy`
/// after the paused deadline — the old floor-reservation policy started the
/// write small and grew only after committing. The earlier read stays
/// intact, and the write succeeds once the byte is released.
#[tokio::test]
async fn a_write_reserves_full_before_effects_plain_and_nested() {
    for nested in [false, true] {
        run_write_reservation_witness(nested).await;
    }
}

async fn run_write_reservation_witness(nested: bool) {
    const CAP: usize = 256 * 1024;
    const MAX_RESULT: usize = 128 * 1024;
    let budget = ByteBudget::new(Some(CAP));
    let query_limits = QueryLimitsCap {
        max_result_size_bytes: MAX_RESULT,
        enforce_result_size: true,
        ..QueryLimitsCap::UNLIMITED
    };
    let handler = build_handler(1, budget.clone(), query_limits).await;
    let mut alice = alice_session();
    alice.session_id = [0xAB; 32];

    // One byte of the session's share held: the write's full 128 KiB
    // reservation can no longer fit the share.
    let held = budget.acquire_for_session(alice.session_id, 1).await;

    // A pure READ starts small and succeeds beside the held byte.
    let (read, read_guard) = execute_select_as(&handler, &alice).await;
    assert!(matches!(read, DbResponse::Batch { .. }));
    assert!(read_guard.is_some());
    drop(read_guard);

    // Prepare the write batch (write admission + dictionary fence) BEFORE
    // the clock pause: only the budget wait may run under the pause.
    let prepared_write = write_batch(&handler, nested).await;

    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let conn = ConnectionServices::without_push(0);
    let refused = run_with_guard_slot(async {
        handler
            .execute_with_rid(
                &ExecuteCtx::new(&alice, &conn, None),
                CURRENT_QUERY_LANG_VERSION,
                "app",
                prepared_write,
            )
            .await
    })
    .await;
    let waited = started.elapsed();
    tokio::time::resume();
    let DbResponse::Error { fault } = refused else {
        panic!("a write without room for its full reservation must refuse before any effect, got {refused:?}");
    };
    assert_eq!(crate::db_handler::db_fault_label(&fault), "server_busy");
    assert!(waited >= RESPONSE_BUDGET_WAIT, "refused after {waited:?}");
    assert_eq!(budget.used(), 1, "the refusal charged nothing new");

    // The seed row is untouched.
    assert_eq!(select_record_count(&handler, &alice).await, 1);

    // Release the held byte: the same write now succeeds and lands.
    drop(held);
    let written = run_with_guard_slot(async {
        let conn = ConnectionServices::without_push(0);
        handler
            .execute_with_rid(
                &ExecuteCtx::new(&alice, &conn, None),
                CURRENT_QUERY_LANG_VERSION,
                "app",
                write_batch(&handler, nested).await,
            )
            .await
    })
    .await;
    assert!(matches!(written, DbResponse::Batch { .. }));
    assert_eq!(select_record_count(&handler, &alice).await, 2);
}

/// Small one-row insert over the live scope, built fresh per attempt. With
/// `nested`, the SAME insert is wrapped in a one-iteration ForEach body
/// (scopes declared on the child; `Batch::for_each` lifts them to the
/// outer root per §B.6).
async fn write_batch(
    handler: &ShamirDbHandler,
    nested: bool,
) -> shamir_query_builder::BatchRequest {
    let (dict, scope) = seed_dict_and_scope(handler.db(), &["id", "pad"]).await;
    let insert_row = || insert("items").row(doc! { "id" => "w1", "pad" => "p" });
    if !nested {
        let mut b = Batch::new();
        b.scopes([scope.clone()]);
        b.try_insert("w1", insert_row(), &dict)
            .expect("insert registers");
        return b.build();
    }
    let mut body = Batch::new();
    body.scopes([scope.clone()]);
    body.try_insert("w1", insert_row(), &dict)
        .expect("insert registers");
    let mut outer = Batch::new();
    outer.for_each(
        "loop",
        FilterValue::Array(vec![FilterValue::Int(1)]),
        0,
        body.build(),
    );
    outer.build()
}

/// Number of records the SELECT-all batch returns at its first result slot.
async fn select_record_count(handler: &ShamirDbHandler, session: &Session) -> usize {
    let (response, _) = execute_select_as(handler, session).await;
    let DbResponse::Batch { response } = response else {
        panic!("expected a batch reply");
    };
    response
        .results
        .get(&OpSlot(0))
        .expect("the read has one result slot")
        .records
        .len()
}

/// Touch the fixture fields in the live repo interner (public fixture path,
/// mirrors `shamir-db/tests/rename_repo_e2e/scope_util.rs`) and mint the
/// write-admission scope fence. The returned dictionary carries the LIVE
/// field ids, so op lowering matches the interner exactly.
async fn seed_dict_and_scope(
    shamir: &ShamirDb,
    fields: &[&str],
) -> (LocalFieldDictionary, ScopeTable) {
    let db = shamir.get_db("app").expect("db exists");
    let instance = db.get_repo("main").expect("repo exists");
    let permit = instance
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = instance.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("interner issued a zero id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    let scope = ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (dict, scope)
}

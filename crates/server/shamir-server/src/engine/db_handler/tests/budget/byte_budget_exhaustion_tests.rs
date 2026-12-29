//! Behavioral tests for the RI-15 global in-flight response-byte budget as
//! wired through `ShamirDbHandler::execute`.
//!
//! `execute` stashes the acquired [`crate::byte_budget::ByteBudgetGuard`] in
//! a task-local (`crate::byte_budget::stash_guard`) rather than returning
//! it directly (its return type is `DbResponse`, asserted on by
//! `node_mode_tests.rs`). These tests reproduce the same
//! `run_with_guard_slot` / `take_stashed_guard` pairing that
//! `connection::request_loop` uses in production, so each simulated
//! "dispatch task" here is a `tokio::spawn`ed future scoped exactly like a
//! real one.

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
use shamir_query_types::read::{FieldId, ScopeTable};

use crate::byte_budget::{run_with_guard_slot, take_stashed_guard, ByteBudget, ByteBudgetGuard};
use crate::db_handler::config::QueryLimitsCap;
use crate::db_handler::execute::ExecuteCtx;
use crate::db_handler::handler::{DbResponse, ShamirDbHandler};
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
/// `alice` (mirrors `node_mode_tests.rs::build_handler`). `byte_budget` and
/// `query_limits` are installed on the handler as-is (caller controls
/// whether either gate is active).
///
/// CR-B2: `query_limits` matters even for tests that only care about the
/// RI-15 budget — `ShamirDbHandler::execute` now reserves
/// `batch.limits.max_result_size` (clamped to
/// `query_limits.max_result_size_bytes`) UPFRONT, before execution. Passing
/// `QueryLimitsCap::UNLIMITED` here would leave that clamp at the client's
/// raw default (`BatchLimits::default().max_result_size` = 10 MiB), an
/// unrealistic upfront estimate against a tiny test-sized budget cap — mirrors
/// production, where config-load validation already requires
/// `max_inflight_response_bytes >= max_result_size_bytes`, so a bounded RI-15
/// budget always implies a bounded per-batch cap in practice.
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

    // Seed rows through the handler path (execute) so table state is
    // identical to how a real client would populate it.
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

/// Run the raw numeric wire handler for a SELECT-all batch, scoped like a
/// dispatch task. Returns the response plus its writer reservation. The
/// caller picks the session id: same-share accounting (#2617) charges
/// keyed acquisitions to their session, so concurrent requests in one test
/// must use distinct ids.
async fn execute_select_with_guard(
    handler: &ShamirDbHandler,
    session: Session,
) -> (DbResponse, Option<ByteBudgetGuard>) {
    let req = shamir_query_types::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_string(),
        batch: select_all_batch(handler).await,
    };
    let req_bytes = shamir_query_types::wire::codec::wire_encode(&req).expect("encode request");
    let conn = ConnectionServices::without_push(0);
    run_with_guard_slot(async {
        let reply = handler
            .handle(&session, &req_bytes, &conn)
            .await
            .expect("handle");
        let response = shamir_query_types::wire::codec::wire_decode(&reply).expect("decode reply");
        (response, take_stashed_guard())
    })
    .await
}

/// `alice_session()` with a distinct session id: `Session::new` zeroes the
/// id, and two requests sharing the zero id would land on one reply-budget
/// share (#2617) instead of two global-budget slots.
fn session_with_id(id: u8) -> Session {
    let mut session = alice_session();
    session.session_id = [id; 32];
    session
}

/// Measure the actual serialized size of one SELECT-all response by
/// running it against an UNBOUNDED budget / UNLIMITED size cap first — this
/// is what a production cap would be sized relative to, and keeps the test
/// independent of the exact msgpack encoding overhead.
async fn measure_one_response_size(n_rows: usize) -> usize {
    let handler = build_handler(n_rows, ByteBudget::unbounded(), QueryLimitsCap::UNLIMITED).await;
    let session = alice_session();
    let conn = ConnectionServices::without_push(0);
    let request = shamir_query_types::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: select_all_batch(&handler).await,
    };
    let req_bytes = shamir_query_types::wire::codec::wire_encode(&request).expect("encode request");
    let response_bytes = handler
        .handle(&session, &req_bytes, &conn)
        .await
        .expect("handle request");
    let response: DbResponse =
        shamir_query_types::wire::codec::wire_decode(&response_bytes).expect("decode reply");
    // The charge is the measured reply bytes themselves: re-encoding the
    // decoded value can differ in size, so the handler output is the measure.
    match response {
        DbResponse::Batch { .. } => response_bytes.len(),
        other => panic!("expected DbResponse::Batch, got {other:?}"),
    }
}

/// N concurrent max-size-response batches saturate the budget; the
/// (N+1)-th blocks until one of the first N's guard is released — mirroring
/// the production sequence where the WRITER task (not the dispatch task)
/// drops the guard after the socket write completes.
#[tokio::test]
async fn exhaustion_blocks_until_release() {
    let one_response = measure_one_response_size(50).await;
    assert!(one_response > 0, "sanity: response must be non-empty");

    // Cap admits exactly 2 concurrent max-size responses (with a little
    // slack so encoding jitter across identical queries can't flake it).
    let cap = one_response * 2 + one_response / 2;
    let budget = ByteBudget::new(Some(cap));
    // CR-B2: `execute` now reserves `batch.limits.max_result_size` (clamped
    // to this cap) UPFRONT, before execution, and only shrinks it down to
    // the actual size afterward. `max_result_size_bytes` is set TIGHT here
    // (close to `one_response`, not a loose multiple of it) so the upfront
    // estimate closely tracks the actual size — since request 1 and 2 below
    // run sequentially and request 1's guard is still HELD (not dropped)
    // when request 2's upfront reserve runs, the cap must accommodate
    // "request 1's shrunk actual size + request 2's upfront estimate", not
    // "2x the actual size" as it would under the old post-hoc-only
    // accounting. A loose upfront cap (e.g. `one_response * 2`) would make
    // request 2's upfront reserve alone nearly saturate this test's cap
    // on top of request 1's already-held actual bytes. Mirrors production's
    // config-load invariant that the RI-15 cap is always at least
    // 2 * `max_result_size_bytes` (#2617 reply-budget share); without ANY
    // realistic cap here the upfront
    // estimate would fall back to the client's raw 10 MiB default, which
    // could never fit this tiny test-sized budget at all.
    let query_limits = QueryLimitsCap {
        max_result_size_bytes: one_response + one_response / 10,
        ..QueryLimitsCap::UNLIMITED
    };
    let handler = Arc::new(build_handler(50, budget.clone(), query_limits).await);

    // Two "in-flight responses" saturate the budget — distinct sessions:
    // same-share accounting (#2617) charges each keyed request to its own
    // session, so one zeroed id would trip the share instead of the cap.
    let (resp1, guard1) = execute_select_with_guard(&handler, session_with_id(0xA1)).await;
    assert!(matches!(resp1, DbResponse::Batch { .. }));
    let guard1 = guard1.expect("bounded budget must stash a guard");

    let (resp2, guard2) = execute_select_with_guard(&handler, session_with_id(0xB2)).await;
    assert!(matches!(resp2, DbResponse::Batch { .. }));
    let guard2 = guard2.expect("bounded budget must stash a guard");

    // Tolerance: `one_response` was measured from a SEPARATE execution
    // (`measure_one_response_size`); a response's serialized size can vary
    // by a few bytes call-to-call (e.g. a timing-derived stats field
    // crossing a msgpack varint width boundary), observed in CI as an
    // off-by-1..2-byte mismatch on macOS/Windows runners. The invariant
    // under test is "the budget accumulated roughly 2x, not just 1x" — a
    // 16-byte tolerance is generous against encoding jitter while still
    // catching a real accounting bug (which would be off by a whole
    // response's worth of bytes, not a handful).
    let used = budget.used();
    assert!(
        used + 16 >= one_response * 2,
        "two in-flight responses must reserve at least ~2x one response's bytes (used={}, one={})",
        used,
        one_response,
    );

    // A third concurrent response cannot fit — it must block.
    let handler_clone = Arc::clone(&handler);
    tokio::time::pause();
    let third = tokio::spawn(async move {
        execute_select_with_guard(&handler_clone, session_with_id(0xC3)).await
    });

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !third.is_finished(),
        "third response must be blocked while the budget is saturated by two guards"
    );

    // Release one of the first two — the third must now be able to
    // proceed (this simulates the writer task finishing its socket write
    // and dropping the guard).
    drop(guard1);
    tokio::time::resume();

    let (resp3, guard3) = tokio::time::timeout(Duration::from_secs(5), third)
        .await
        .expect("third response must unblock after a release")
        .expect("dispatch task must not panic");
    assert!(matches!(resp3, DbResponse::Batch { .. }));
    let _guard3 = guard3.expect("bounded budget must stash a guard");

    drop(guard2);
    drop(_guard3);
    assert_eq!(
        budget.used(),
        0,
        "every guard released; budget must be fully drained"
    );
}

/// Release path on write error (simulated closed socket / write failure):
/// dropping the guard WITHOUT ever performing a successful write (i.e. the
/// writer task's error branch) must still return the reserved bytes to the
/// budget — the budget cannot leak just because the socket write failed.
#[tokio::test]
async fn release_on_simulated_write_error_recovers_budget() {
    let one_response = measure_one_response_size(50).await;
    let cap = one_response + one_response / 2;
    let budget = ByteBudget::new(Some(cap));
    // CR-B2: see `exhaustion_blocks_until_release`'s comment — a realistic
    // `max_result_size_bytes` is required so the upfront reservation
    // (`batch.limits.max_result_size` clamped to this cap) is meaningful
    // relative to this test's tiny budget cap.
    let query_limits = QueryLimitsCap {
        max_result_size_bytes: cap,
        ..QueryLimitsCap::UNLIMITED
    };
    let handler = build_handler(50, budget.clone(), query_limits).await;

    let (resp, guard) = execute_select_with_guard(&handler, session_with_id(0xD4)).await;
    assert!(matches!(resp, DbResponse::Batch { .. }));
    let guard = guard.expect("bounded budget must stash a guard");
    // The reply carries `execution_time_us` as a variable-width integer, so two
    // runs of the same query differ by at most 8 bytes (fixint 1 .. u64 9).
    assert!(budget.used() + 8 >= one_response);

    // Simulate the writer task's error path: `connection::request_loop`'s
    // writer drops `budget_guard` unconditionally after
    // `write_frame_prereserved` regardless of whether that call returned
    // `Err` (broken pipe / dead client) — reproduced here by dropping the
    // guard without any successful write ever having happened.
    drop(guard);

    assert_eq!(
        budget.used(),
        0,
        "a guard dropped on the write-error path must still release its bytes \
         (this is the WriterMsg::Reply/ReplyAndClose write-error branch in \
         connection::request_loop — release must not depend on write success)"
    );

    // Budget must be usable again immediately — no permanent leak.
    let (resp2, guard2) = execute_select_with_guard(&handler, session_with_id(0xE5)).await;
    assert!(matches!(resp2, DbResponse::Batch { .. }));
    drop(guard2);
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

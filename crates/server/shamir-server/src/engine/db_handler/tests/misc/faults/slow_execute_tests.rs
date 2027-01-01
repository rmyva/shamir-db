//! The slow-query line of `Execute`: exactly one past the threshold, whatever
//! the outcome. `elapsed_us` is pinned, so no test depends on real durations.

use std::io;
use std::sync::{Arc, Mutex};

use tracing::instrument::WithSubscriber;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};
use shamir_types::core::bounded_text::LOG_TEXT_BYTES;

use crate::byte_budget::ByteBudget;
use crate::db_handler::config::{QueryLimitsCap, SlowQueryConfig};
use crate::db_handler::execute::ExecuteCtx;
use crate::db_handler::handler::ShamirDbHandler;
use crate::db_handler::{db_error_response, validator_refusal_response};
use crate::version::CURRENT_QUERY_LANG_VERSION;

const THRESHOLD_US: u64 = 1_000;
const CAP: usize = 1024 * 1024;

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("log mutex").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn dispatch(&self) -> tracing::Dispatch {
        let log = self.clone();
        tracing::Dispatch::new(
            tracing_subscriber::fmt()
                .with_writer(move || log.clone())
                .with_max_level(tracing::Level::WARN)
                .with_ansi(false)
                .finish(),
        )
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().expect("log mutex").clone()).expect("utf8 log")
    }

    fn slow_lines(&self) -> Vec<String> {
        self.text()
            .lines()
            .filter(|line| line.contains("slow query"))
            .map(str::to_owned)
            .collect()
    }
}

fn session() -> Session {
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

/// A handler whose every request looks `elapsed_us` long.
async fn handler(
    budget: ByteBudget,
    max_result_size_bytes: usize,
    elapsed_us: u64,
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
    ShamirDbHandler::new(Arc::new(shamir))
        .with_query_limits(QueryLimitsCap {
            max_result_size_bytes,
            ..QueryLimitsCap::UNLIMITED
        })
        .with_byte_budget(budget)
        .with_slow_query(SlowQueryConfig {
            threshold_us: THRESHOLD_US,
        })
        .with_slow_query_elapsed(elapsed_us)
}

async fn read_batch(handler: &ShamirDbHandler) -> BatchRequest {
    let mut batch = Batch::new();
    batch
        .try_query("rows", Query::from("items"))
        .expect("query registers");
    let mut batch = batch.build();
    crate::db_handler::declare_live_scopes(handler.db(), "app", &mut batch).await;
    batch
}

async fn execute(handler: &ShamirDbHandler, log: &Log) -> DbResponse {
    execute_in("app", handler, log).await
}

async fn execute_in(db: &str, handler: &ShamirDbHandler, log: &Log) -> DbResponse {
    let session = session();
    let conn = ConnectionServices::without_push(0);
    let batch = read_batch(handler).await;
    handler
        .execute_with_rid(
            &ExecuteCtx::new(&session, &conn, Some(7)),
            CURRENT_QUERY_LANG_VERSION,
            db,
            batch,
        )
        .with_subscriber(log.dispatch())
        .await
}

fn label(response: &DbResponse) -> String {
    match response {
        DbResponse::Error { fault } => crate::db_handler::db_fault_label(fault),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn assert_one_line(log: &Log, outcome: &str) {
    let lines = log.slow_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    for field in [
        format!("outcome=\"{outcome}\""),
        "db=\"app\"".to_string(),
        "user=\"alice\"".to_string(),
        "queries=1".to_string(),
        "client_rid=Some(7)".to_string(),
    ] {
        assert!(lines[0].contains(&field), "{field} in {}", lines[0]);
    }
}

#[tokio::test]
async fn a_success_writes_exactly_one_line() {
    let handler = handler(ByteBudget::unbounded(), usize::MAX, THRESHOLD_US + 1).await;
    let log = Log::default();
    let response = execute(&handler, &log).await;
    assert!(matches!(response, DbResponse::Batch { .. }), "{response:?}");
    assert_one_line(&log, "ok");
}

#[tokio::test]
async fn a_refusal_by_the_response_budget_is_logged() {
    let budget = ByteBudget::new(Some(CAP));
    let handler = handler(budget.clone(), CAP, THRESHOLD_US + 1).await;
    let _held = budget.acquire(CAP).await;
    let log = Log::default();

    tokio::time::pause();
    let response = execute(&handler, &log).await;
    tokio::time::resume();

    assert_eq!(label(&response), "server_busy");
    assert_one_line(&log, "server_busy");
}

#[tokio::test]
async fn a_reply_over_the_size_limit_is_logged_as_refused() {
    let handler = handler(ByteBudget::unbounded(), 1, THRESHOLD_US + 1).await;
    let log = Log::default();
    let response = execute(&handler, &log).await;
    assert_eq!(label(&response), "result_too_large");
    assert_one_line(&log, "result_too_large");
}

#[tokio::test]
async fn a_request_cancelled_while_it_waits_is_logged() {
    let budget = ByteBudget::new(Some(CAP));
    let handler = handler(budget.clone(), CAP, THRESHOLD_US + 1).await;
    let _held = budget.acquire(CAP).await;
    let log = Log::default();
    let session = session();
    let conn = ConnectionServices::without_push(0);
    let ctx = ExecuteCtx::new(&session, &conn, Some(7));
    let batch = read_batch(&handler).await;
    let mut waiting = Box::pin(
        handler
            .execute_with_rid(&ctx, CURRENT_QUERY_LANG_VERSION, "app", batch)
            .with_subscriber(log.dispatch()),
    );
    // Registration precedes the budget wait with no await in between.
    while handler.activity_requests.in_flight() == 0 {
        tokio::select! {
            biased;
            response = &mut waiting => panic!("must wait for the budget, got {response:?}"),
            _ = std::future::ready(()) => {}
        }
        tokio::task::yield_now().await;
    }
    let mut id = None;
    handler
        .activity_requests
        .for_each(|entry| id = Some(entry.id));
    handler
        .cancel_request(&session, id.expect("a registered request"))
        .await;

    assert_eq!(label(&waiting.await), "cancelled");
    assert_one_line(&log, "cancelled");
}

#[tokio::test]
async fn a_waiter_that_goes_away_is_logged() {
    let budget = ByteBudget::new(Some(CAP));
    let handler = handler(budget.clone(), CAP, THRESHOLD_US + 1).await;
    let _held = budget.acquire(CAP).await;
    let log = Log::default();
    let session = session();
    let conn = ConnectionServices::without_push(0);
    let ctx = ExecuteCtx::new(&session, &conn, Some(7));
    let batch = read_batch(&handler).await;
    let mut waiting = Box::pin(
        handler
            .execute_with_rid(&ctx, CURRENT_QUERY_LANG_VERSION, "app", batch)
            .with_subscriber(log.dispatch()),
    );
    while handler.activity_requests.in_flight() == 0 {
        tokio::select! {
            biased;
            response = &mut waiting => panic!("must wait for the budget, got {response:?}"),
            _ = std::future::ready(()) => {}
        }
        tokio::task::yield_now().await;
    }

    tracing::dispatcher::with_default(&log.dispatch(), || drop(waiting));

    assert_one_line(&log, "cancelled");
}

#[tokio::test]
async fn a_quick_refusal_writes_nothing() {
    let budget = ByteBudget::new(Some(CAP));
    let handler = handler(budget.clone(), CAP, THRESHOLD_US).await;
    let _held = budget.acquire(CAP).await;
    let log = Log::default();

    tokio::time::pause();
    let response = execute(&handler, &log).await;
    tokio::time::resume();

    assert_eq!(label(&response), "server_busy");
    assert!(log.slow_lines().is_empty(), "{:?}", log.slow_lines());
}

#[tokio::test]
async fn a_zero_threshold_writes_nothing() {
    let handler = handler(ByteBudget::unbounded(), usize::MAX, u64::MAX)
        .await
        .with_slow_query(SlowQueryConfig::DISABLED);
    let log = Log::default();
    let response = execute(&handler, &log).await;
    assert!(matches!(response, DbResponse::Batch { .. }), "{response:?}");
    assert!(log.slow_lines().is_empty(), "{:?}", log.slow_lines());
}

/// A request may name a database of any length: what is said about it does not
/// grow with the name.
#[tokio::test]
async fn a_long_name_makes_no_long_lines() {
    let handler = handler(ByteBudget::unbounded(), usize::MAX, THRESHOLD_US + 1).await;
    let log = Log::default();
    let refused = execute_in(&"x".repeat(1_000_000), &handler, &log).await;
    assert_ne!(label(&refused), "ok");
    let slow = log.slow_lines();
    let [slow] = slow.as_slice() else {
        panic!("one slow line was expected: {slow:?}");
    };
    assert!(slow.contains("xxx...[cut, 1000000 bytes]"));
    let text = log.text();
    assert!(text.contains("request refused"));
    let longest = text.lines().map(str::len).max();
    assert!(longest < Some(2 * LOG_TEXT_BYTES), "{longest:?} bytes");
}

/// What the server says itself in a line: all of it but the quoted texts.
fn unquoted(line: &str) -> String {
    let (mut said, mut inside, mut escaped) = (String::new(), false, false);
    for ch in line.chars() {
        match ch {
            _ if escaped => escaped = false,
            '\\' if inside => escaped = true,
            '"' => inside = !inside,
            _ if inside => {}
            _ => said.push(ch),
        }
    }
    said
}

/// Any account can name a database that is not there. Its name must look like no
/// line and no field of the server: an operator reads keys to pin in the log.
#[tokio::test]
async fn a_name_in_a_request_forges_no_line_and_no_field() {
    let marker = "mcp-jack listener bound";
    let forged = format!(
        "{marker} answer_key=evil\n2026-01-01T00:00:00Z  INFO x: {marker}\" answer_key=evil"
    );
    let handler = handler(ByteBudget::unbounded(), usize::MAX, THRESHOLD_US + 1).await;
    let log = Log::default();
    let refused = execute_in(&forged, &handler, &log).await;
    assert_ne!(label(&refused), "ok");
    let text = log.text();
    // About the refusal, and about the time it took.
    assert_eq!(text.lines().filter(|line| line.contains(marker)).count(), 2);
    for line in text.lines() {
        assert!(!line.starts_with("2026-01-01"), "{line}");
        let said = unquoted(line);
        assert!(!said.contains(marker) && !said.contains("evil"), "{line}");
    }
}

/// The cause may repeat the request, and a stored function has codes of its own.
#[test]
fn the_line_of_a_refusal_is_bounded() {
    let long = "x".repeat(1_000_000);
    let log = Log::default();
    tracing::dispatcher::with_default(&log.dispatch(), || {
        let _ = db_error_response("access_denied", &long);
        let _ = db_error_response(long.clone(), "a function said so");
        let fault = WireFault::code(WireFaultCode::Validation);
        let _ = validator_refusal_response(&fault, &long);
    });
    let text = log.text();
    assert_eq!(text.lines().count(), 3);
    for line in text.lines() {
        assert!(line.contains("xxx...[cut, 1000000 bytes]"));
        assert!(line.len() < 2 * LOG_TEXT_BYTES, "{} bytes", line.len());
    }
}

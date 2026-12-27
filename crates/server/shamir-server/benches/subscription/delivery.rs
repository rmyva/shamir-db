//! Live Subscriptions — delivery-mode benches (Д4 snapshot, Д5 reactive).
//!
//! Covers paths the sibling `subscription_throughput.rs` bench skips:
//!
//! * **Snapshot** (`initial: true`) — on subscribe, the bridge scans the
//!   target table, emits one `Event` per row, then a terminal `Ready`
//!   frame. Subscribe runs in untimed setup; the snapshot cell measures
//!   remaining frame drain + unsubscribe, NOT subscribe-to-Ready latency.
//!   Table sizes sweep 100 → 10k (smallest tier by default; set
//!   `BENCH_SUBSCRIPTION_DELIVERY_SCALING=1` for the full ladder) to
//!   characterise the scan cost.
//!
//! * **Reactive batch** (`DeliverMode::Batch(SubBatchOp)`) — on every
//!   change the server clones `bind`, injects `$event.*`, then executes
//!   the sub-batch and ships its msgpack-encoded `BatchResponse` as the
//!   Event payload. Integrated cost of `inject_event_bindings` +
//!   `execute_reactive_batch` + the inner Find + payload assembly +
//!   push, per change. Single 1-insert variant (the harness owns
//!   repetition count).
//!
//! `DeliverMode::Call` is intentionally NOT benched here: it requires a
//! registered stored function and there's no in-memory funclib fixture
//! the bench can reach from this crate without dragging WASM setup into
//! the bench harness. Reactive::Batch already exercises the
//! `execute_reactive_*` / `$event.*` injection path that Call shares.
//!
//! Everything is built via the typed `shamir-query-builder` API; the
//! frame-capture / mpsc / settle-delay scaffolding mirrors
//! `subscription_throughput.rs` line-for-line so numbers are comparable.
//!
//! Both groups need per-iteration fresh state (a fresh subscription so
//! the registry doesn't accumulate across samples for snapshot; a fresh
//! DB + registry so subscription ids/changefeed watermarks don't
//! accumulate for reactive) — both use `bench_batched_async`.

use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bench_scale_tool::Harness;
use tokio::sync::mpsc::{
    channel, unbounded_channel, Receiver, Sender, UnboundedReceiver, UnboundedSender,
};
use tokio::time::timeout;

use shamir_collections::new_map;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::{
    ConnectionServices, PreparedPush, PushRejected, PushSink,
};
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::subscribe::Subscribe;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_builder::Query;

use std::rc::Rc;

use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::batch::{BatchRequest, SubBatchOp};
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::subscription_wire::{
    decode_push, decode_subscription_data, PushKind, SubscriptionData, SubscriptionDataOp,
    SubscriptionResultValue,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::write::DVal;
use shamir_query_types::TableRef;

use shamir_server::db_handler::{DbRequest, DbResponse, ShamirDbHandler};
use shamir_server::subscriptions::SubscriptionRegistry;

// ── CapturePush: drains delivered frames into an mpsc ──
// Legacy accepting cells use finite per-iteration worklists (snapshot N
// Events + Ready, reactive one Event); no sustained producer loop is timed.

struct CapturePush {
    tx: UnboundedSender<Vec<u8>>,
}

impl PushSink for CapturePush {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let tx = &self.tx;
        let mut retained = Some(frame);
        Ok(Box::new(move || {
            let frame = retained.take().ok_or(PushRejected)?;
            match tx.send(frame) {
                Ok(()) => Ok(()),
                Err(err) => {
                    retained = Some(err.0);
                    Err(PushRejected)
                }
            }
        }))
    }
}

fn capture() -> (Arc<dyn PushSink>, UnboundedReceiver<Vec<u8>>) {
    let (tx, rx) = unbounded_channel();
    (Arc::new(CapturePush { tx }), rx)
}

// Fixed two-row snapshot: two Events + Ready, each rejected twice before
// acceptance. Attempts (including bytes) fit in nine bounded channel slots.
// No map/lock is needed: sequence numbers address a closed three-frame set.
const RETRY_ROWS: usize = 2;
const REJECT_FIRST: usize = 2;
const RETRY_FRAMES: usize = RETRY_ROWS + 1;

struct BoundedRejectPush {
    attempts: Vec<AtomicUsize>,
    tx: Sender<RecordedFrame>,
}

impl PushSink for BoundedRejectPush {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let env = decode_push(&frame).expect("valid push envelope");
        let seq = usize::try_from(env.seq).expect("small snapshot sequence");
        assert!(seq < RETRY_FRAMES, "unexpected frame: {env:?}");
        let attempt = &self.attempts[seq];
        let tx = &self.tx;
        let mut retained = Some(frame);
        Ok(Box::new(move || {
            let n = attempt.fetch_add(1, Ordering::Relaxed);
            assert!(
                n <= REJECT_FIRST,
                "duplicate accepted frame after {n} attempts"
            );
            let accepted = n == REJECT_FIRST;
            if accepted {
                // The actual bytes move into the recorder on acceptance.
                let frame = retained.take().ok_or(PushRejected)?;
                tx.try_send((frame, true)).expect("bounded retry recorder");
                Ok(())
            } else {
                // Rejected OBSERVATION is a raw-byte clone by design; the
                // retained Vec stays for the retry.
                let frame = retained.as_ref().ok_or(PushRejected)?.clone();
                tx.try_send((frame, false)).expect("bounded retry recorder");
                Err(PushRejected)
            }
        }))
    }
}

/// Recorded frame bytes plus whether the sink accepted that attempt.
type RecordedFrame = (Vec<u8>, bool);

fn bounded_reject_capture() -> (Arc<dyn PushSink>, Receiver<RecordedFrame>) {
    let (tx, rx) = channel(RETRY_FRAMES * (REJECT_FIRST + 1));
    let attempts = (0..RETRY_FRAMES).map(|_| AtomicUsize::new(0)).collect();
    (Arc::new(BoundedRejectPush { attempts, tx }), rx)
}

fn fixture_session() -> Session {
    let mut s = Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        1_000_000,
    );
    s.session_id = [0x11; 32];
    s
}

fn conn_with(push: Arc<dyn PushSink>, registry: Arc<SubscriptionRegistry>) -> ConnectionServices {
    ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry as Arc<dyn std::any::Any + Send + Sync>),
    }
}

fn encode(req: &DbRequest) -> Vec<u8> {
    wire_encode(req).expect("encode")
}
fn decode(bytes: &[u8]) -> DbResponse {
    let mut response: DbResponse = wire_decode(bytes).expect("decode");
    if let DbResponse::Batch {
        response: batch_response,
    } = &mut response
    {
        if let Some(result) = batch_response.results.get_mut(&OpSlot(0)) {
            result
                .resolve_value(QueryResultValueKind::Grant)
                .expect("grant slot resolves");
        }
    }
    response
}
fn execute_built(db: &str, batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch,
    }
}

// `create_db`/`add_repo` (System-owned) persist ResourceMeta::owned_enforced
// (owner-only 0o700) rather than the old open 0o777 default. `fixture_session()`
// above is a regular ("alice") session, not a superuser, so it resolves to
// Actor::User(principal64([0xAB; 16])) and needs ownership to pass the gate —
// both setup helpers below stamp that same actor via the `_as` variants.

async fn make_db_one_repo(db: &str, repo: &str, table: &str) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let bench_user = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as(db, bench_user.clone())
        .await
        .expect("create_db");
    let cfg = RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table));
    shamir.add_repo_as(db, cfg, bench_user).await.unwrap();
    Arc::new(shamir)
}

async fn make_db_two_tables(db: &str, repo: &str, table_a: &str, table_b: &str) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let bench_user = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as(db, bench_user.clone())
        .await
        .expect("create_db");
    let cfg = RepoConfig::new(repo, BoxRepoFactory::in_memory())
        .add_table(TableConfig::new(table_a))
        .add_table(TableConfig::new(table_b));
    shamir.add_repo_as(db, cfg, bench_user).await.unwrap();
    Arc::new(shamir)
}

/// Submit a subscribe Batch and return the assigned subscription id.
async fn subscribe_and_get_id(
    handler: &ShamirDbHandler,
    session: &Session,
    conn: &ConnectionServices,
    db: &str,
    sub_op: shamir_query_types::subscribe::SubscribeOp,
) -> u64 {
    let mut sb = Batch::new();
    sb.id(1);
    sb.subscribe("m", sub_op);
    let resp = decode(
        &handler
            .handle(session, &encode(&execute_built(db, sb.build())), conn)
            .await
            .unwrap(),
    );
    match resp {
        DbResponse::Batch { response } => {
            let v = response
                .results
                .get(&OpSlot(0))
                .and_then(|qr| qr.value.as_ref())
                .expect("subscribe result has no value");
            match v {
                QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant)) => {
                    grant.sub.expect("subscription not activated")
                }
                other => panic!("expected subscribe grant: {other:?}"),
            }
        }
        other => panic!("expected Batch response, got {:?}", other),
    }
}

/// Drain push frames from `rx` until `target` Event frames for `sub_id`
/// arrive. Returns the number of events drained (and drops other kinds).
async fn drain_events_for(
    rx: &mut UnboundedReceiver<Vec<u8>>,
    sub_id: u64,
    target: usize,
    dur: Duration,
) -> usize {
    let deadline = tokio::time::Instant::now() + dur;
    let mut got = 0usize;
    while got < target {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline - now;
        let Ok(frame) = timeout(remaining, rx.recv()).await else {
            break;
        };
        let Some(frame) = frame else { break };
        let env = match decode_push(&frame) {
            Ok(e) => e,
            Err(_) => continue,
        };
        if env.sub == sub_id && env.kind == PushKind::Event {
            got += 1;
        }
    }
    got
}

/// Drain push frames until `target` Events AND a terminal Ready for
/// `sub_id` arrive (snapshot delivery pattern: N Events → Ready).
/// Returns the number of Event frames seen before Ready.
async fn drain_snapshot(
    rx: &mut UnboundedReceiver<Vec<u8>>,
    sub_id: u64,
    target: usize,
    dur: Duration,
) -> (usize, bool) {
    let deadline = tokio::time::Instant::now() + dur;
    let mut got = 0usize;
    let mut ready = false;
    while !ready {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline - now;
        let Ok(frame) = timeout(remaining, rx.recv()).await else {
            break;
        };
        let Some(frame) = frame else { break };
        let env = match decode_push(&frame) {
            Ok(e) => e,
            Err(_) => continue,
        };
        if env.sub != sub_id {
            continue;
        }
        match env.kind {
            PushKind::Event => got += 1,
            PushKind::Ready => ready = true,
            _ => {}
        }
    }
    let _ = target; // target only documents expected Event count
    (got, ready)
}

/// Seed `table` with `n` deterministic rows. Uses the typed insert
/// builder — one row per Batch (matches the throughput bench's pattern
/// and keeps each insert independent so the engine doesn't batch-amortize).
async fn seed_table(
    handler: &ShamirDbHandler,
    session: &Session,
    conn: &ConnectionServices,
    db: &str,
    table: &str,
    n: usize,
    dicts: &(Rc<dyn FieldResolver>, ScopeTable),
) {
    let (resolver, scope) = (&dicts.0, &dicts.1);
    for i in 0..n {
        let mut wb = Batch::new();
        wb.id((i as u64) + 1);
        wb.scopes([scope.clone()]);
        let op = insert(table)
            .row(
                doc! { "_id" => format!("k{i}") }
                    .set("thread_id", (i as i64) % 16)
                    .unwrap()
                    .set("body", format!("seed-{i}"))
                    .unwrap(),
            )
            .build(resolver.as_ref())
            .expect("insert builder");
        wb.insert("ins", op);
        let _ = handler
            .handle(session, &encode(&execute_built(db, wb.build())), conn)
            .await
            .unwrap();
    }
}

// =============================================================================
// Group 1 — Snapshot delivery (Д4)
// =============================================================================

/// Handler + seeded table shared across every iteration of one `n` variant
/// (seeding happens once, outside the timed loop).
struct SnapshotShared {
    handler: Arc<ShamirDbHandler>,
    n: usize,
}

struct SnapshotIterState {
    handler: Arc<ShamirDbHandler>,
    session: Session,
    conn: ConnectionServices,
    registry: Arc<SubscriptionRegistry>,
    rx: UnboundedReceiver<Vec<u8>>,
    sub_id: u64,
    n: usize,
}

async fn snapshot_setup(shared: Arc<SnapshotShared>) -> SnapshotIterState {
    let s = fixture_session();
    // Fresh push channel + registry per iter so the measurement isolates
    // one snapshot delivery and memory doesn't pile up across samples.
    let (push, rx) = capture();
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = conn_with(push, registry.clone());

    let sub_op = Subscribe::table(TableRef::with_repo("main", "messages"))
        .with_initial()
        .build();
    let sub_id = subscribe_and_get_id(&shared.handler, &s, &conn, "app", sub_op).await;

    SnapshotIterState {
        handler: shared.handler.clone(),
        session: s,
        conn,
        registry,
        rx,
        sub_id,
        n: shared.n,
    }
}

async fn snapshot_routine(mut state: SnapshotIterState) {
    let (got, ready) = drain_snapshot(
        &mut state.rx,
        state.sub_id,
        state.n,
        Duration::from_secs(30),
    )
    .await;
    assert!(ready, "snapshot did not terminate with Ready frame");
    assert_eq!(
        got, state.n,
        "snapshot Event count mismatch: got {got}/{}",
        state.n
    );
    black_box((state.sub_id, got));

    // Tear the subscription down so the registry stays empty.
    let mut ub = Batch::new();
    ub.id(99);
    ub.unsubscribe("u", state.sub_id);
    let _ = state
        .handler
        .handle(
            &state.session,
            &encode(&execute_built("app", ub.build())),
            &state.conn,
        )
        .await
        .unwrap();
    assert_eq!(state.registry.count(), 0);
}

// =============================================================================
// Group 2 — Reactive delivery (Д5: DeliverMode::Batch)
// =============================================================================

/// Inserts per measured call in the reactive-delivery routine.
///
/// Kept at 1: the harness owns repetition count, so an inner loop of N
/// sequential single-row inserts just inflates per-call cost. Each call
/// fires ONE insert → triggers ONE reactive sub-batch execution → drains
/// ONE event. That's the cheap unit of reactive delivery cost.
const REACTIVE_N: usize = 1;

struct ReactiveIterState {
    handler: ShamirDbHandler,
    resolver: Rc<dyn FieldResolver>,
    scope: ScopeTable,
    session: Session,
    conn: ConnectionServices,
    rx: UnboundedReceiver<Vec<u8>>,
    sub_id: u64,
}

async fn reactive_setup() -> ReactiveIterState {
    // Fresh DB + registry per iter — keeps subscription ids and
    // changefeed watermarks from accumulating.
    let shamir = make_db_two_tables("app", "main", "messages", "threads").await;
    let (resolver, scope) = live_scope(&shamir, &["_id", "thread_id", "body", "title"]).await;
    let handler = ShamirDbHandler::new(shamir);
    let s = fixture_session();

    // Seed a few `threads` rows so the inner Find has work to do (mirrors
    // the typical reactive pattern: every new message → fetch its thread).
    let (push_seed, _rx_seed) = capture();
    let registry_seed = Arc::new(SubscriptionRegistry::new());
    let conn_seed = conn_with(push_seed, registry_seed);
    for i in 0..8 {
        let mut wb = Batch::new();
        wb.id((i as u64) + 1);
        wb.scopes([scope.clone()]);
        let op = insert("threads")
            .row(
                doc! { "_id" => format!("t{i}") }
                    .set("title", format!("thread-{i}"))
                    .unwrap(),
            )
            .build(resolver.as_ref())
            .expect("insert builder");
        wb.insert("ins", op);
        let _ = handler
            .handle(&s, &encode(&execute_built("app", wb.build())), &conn_seed)
            .await
            .unwrap();
    }

    let (push, rx) = capture();
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = conn_with(push, registry.clone());

    // Build the reactive sub-batch via typed builders: Find all threads
    // on every event.
    let mut inner = Batch::new();
    inner.id(0);
    inner
        .try_query("threads", Query::with_repo("main", "threads"))
        .expect("query registers");
    inner.return_all();
    let sub_batch = SubBatchOp {
        batch: inner.build(),
        bind: new_map(),
    };

    let sub_op = Subscribe::table(TableRef::with_repo("main", "messages"))
        .deliver_batch(sub_batch)
        .build();
    let sub_id = subscribe_and_get_id(&handler, &s, &conn, "app", sub_op).await;

    // Let the bridge attach.
    tokio::time::sleep(Duration::from_millis(80)).await;

    ReactiveIterState {
        handler,
        session: s,
        conn,
        rx,
        sub_id,
        resolver,
        scope,
    }
}

async fn reactive_routine(mut state: ReactiveIterState) {
    for i in 0..REACTIVE_N {
        let mut wb = Batch::new();
        wb.id((i as u64) + 1000);
        wb.scopes([state.scope.clone()]);
        let op = insert("messages")
            .row(
                doc! { "_id" => format!("m{i}") }
                    .set("thread_id", (i as i64) % 8)
                    .unwrap()
                    .set("body", format!("reactive-{i}"))
                    .unwrap(),
            )
            .build(state.resolver.as_ref())
            .expect("insert builder");
        wb.insert("ins", op);
        let _ = state
            .handler
            .handle(
                &state.session,
                &encode(&execute_built("app", wb.build())),
                &state.conn,
            )
            .await
            .unwrap();
    }
    let got = drain_events_for(
        &mut state.rx,
        state.sub_id,
        REACTIVE_N,
        Duration::from_secs(30),
    )
    .await;
    assert_eq!(
        got, REACTIVE_N,
        "reactive delivery lost events: got {got}/{REACTIVE_N}"
    );
    black_box(state.sub_id);
}

fn setup_block_on<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

fn main() {
    let mut h = Harness::new("subscription_delivery", env!("CARGO_MANIFEST_DIR"));

    // -- Group 1: snapshot, table-size sweep.
    //
    // Table size is a genuine structural axis: snapshot delivery scans the
    // full table and pushes one Event per row, so cost grows linearly with N.
    // Default = smallest tier only (cheap per call); set
    // BENCH_SUBSCRIPTION_DELIVERY_SCALING=1 to run the full ladder.
    let wide = std::env::var("BENCH_SUBSCRIPTION_DELIVERY_SCALING")
        .map(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    let snapshot_ns: &[usize] = if wide {
        &[100usize, 1_000, 10_000]
    } else {
        &[100usize]
    };
    for &n in snapshot_ns {
        // One-shot seed shared across all iterations of this variant.
        let shamir = setup_block_on(make_db_one_repo("app", "main", "messages"));
        let (resolver, scope) = setup_block_on(live_scope(&shamir, &["_id", "thread_id", "body"]));
        let handler = Arc::new(ShamirDbHandler::new(shamir));
        let seed_sess = fixture_session();
        let (push_seed, _rx_seed) = capture();
        let registry_seed = Arc::new(SubscriptionRegistry::new());
        let conn_seed = conn_with(push_seed, registry_seed);
        setup_block_on(seed_table(
            &handler,
            &seed_sess,
            &conn_seed,
            "app",
            "messages",
            n,
            &(resolver, scope),
        ));

        let shared = Arc::new(SnapshotShared {
            handler: handler.clone(),
            n,
        });

        let id = format!("subscription_snapshot/drain_unsubscribe/n_{n}");
        h.bench_batched_async(
            &id,
            move || snapshot_setup(shared.clone()),
            snapshot_routine,
        );
    }

    // Required-frame retry: includes subscribe, retained-byte retries,
    // frame drain/assertions and unsubscribe. Production retry delays are
    // measured; they are NOT fixture synchronization or timing assertions.
    // Baseline e1106477 skips rejected Events and Ready instead of retrying:
    // this frozen workload is intentionally UNSUPPORTED there (must fail,
    // never patch old production delivery to manufacture an A/B result).
    let shamir = setup_block_on(make_db_one_repo("app", "main", "messages"));
    let (resolver, scope) = setup_block_on(live_scope(&shamir, &["_id", "thread_id", "body"]));
    let body_id = resolver.field("body").expect("body field");
    let thread_id_id = resolver.field("thread_id").expect("thread_id field");
    let handler = Arc::new(ShamirDbHandler::new(shamir));
    let seed_session = fixture_session();
    let (seed_push, _seed_rx) = capture();
    let seed_conn = conn_with(seed_push, Arc::new(SubscriptionRegistry::new()));
    setup_block_on(seed_table(
        &handler,
        &seed_session,
        &seed_conn,
        "app",
        "messages",
        RETRY_ROWS,
        &(resolver, scope),
    ));
    h.bench_batched_async(
        "subscription_bounded_retry/subscribe_drain_unsubscribe/n_2/k_2",
        move || {
            let handler = Arc::clone(&handler);
            async move {
                let session = fixture_session();
                let registry = Arc::new(SubscriptionRegistry::new());
                let (push, rx) = bounded_reject_capture();
                let conn = conn_with(push, Arc::clone(&registry));
                (handler, session, registry, conn, rx)
            }
        },
        move |(handler, session, registry, conn, mut rx)| async move {
            let sub_op = Subscribe::table(TableRef::with_repo("main", "messages"))
                .with_initial()
                .build();
            let sub_id = subscribe_and_get_id(&handler, &session, &conn, "app", sub_op).await;
            let mut seen = [false; RETRY_ROWS];
            for seq in 0..RETRY_FRAMES {
                let mut retained = None;
                for attempt in 0..=REJECT_FIRST {
                    // A watchdog only; correctness is bytes/count/order,
                    // never an elapsed-time threshold.
                    let (frame, accepted) = timeout(Duration::from_secs(30), rx.recv())
                        .await
                        .expect("required frame retry missing")
                        .expect("retry recorder closed");
                    assert_eq!(accepted, attempt == REJECT_FIRST);
                    if let Some(original) = &retained {
                        assert_eq!(&frame, original, "retry changed serialized bytes");
                    } else {
                        retained = Some(frame.clone());
                    }
                    let env = decode_push(&frame).unwrap();
                    assert_eq!(env.sub, sub_id);
                    assert_eq!(env.seq, seq as u64);
                    assert_eq!(env.gap_at, None);
                    if seq == RETRY_ROWS {
                        assert_eq!(env.kind, PushKind::Ready);
                        assert_eq!(env.data, None);
                    } else {
                        assert_eq!(env.kind, PushKind::Event);
                        let record = match decode_subscription_data(
                            env.data.as_ref().expect("Event payload"),
                        )
                        .unwrap()
                        {
                            SubscriptionData::Records(record) => record,
                            other => panic!("expected numeric Records snapshot payload: {other:?}"),
                        };
                        assert_eq!(record.table, "messages");
                        assert_eq!(record.op, SubscriptionDataOp::Put);
                        let value = record.value.expect("snapshot row");
                        let fields = match value {
                            DVal::Map(fields) => fields,
                            other => panic!("snapshot row must be a record map: {other:?}"),
                        };
                        let body = match fields.get(&body_id) {
                            Some(DVal::String(body)) => body.as_str(),
                            other => panic!("unexpected snapshot body: {other:?}"),
                        };
                        let row = match body {
                            "seed-0" => 0,
                            "seed-1" => 1,
                            other => panic!("unexpected snapshot body: {other}"),
                        };
                        assert_eq!(fields.get(&thread_id_id), Some(&DVal::Int(row as i64)));
                        if accepted {
                            assert!(!seen[row], "duplicate snapshot row");
                            seen[row] = true;
                        }
                    }
                }
            }
            assert!(seen.into_iter().all(|row| row));
            assert!(rx.try_recv().is_err(), "extra delivery attempt");
            let mut ub = Batch::new();
            ub.id(99);
            ub.unsubscribe("u", sub_id);
            handler
                .handle(&session, &encode(&execute_built("app", ub.build())), &conn)
                .await
                .unwrap();
            assert_eq!(registry.count(), 0);
            black_box(sub_id);
        },
    );

    // -- Group 2: reactive batch inserts, N = 1.
    h.bench_batched_async(
        "subscription_reactive/reactive_batch_insert_1",
        reactive_setup,
        reactive_routine,
    );

    h.run();
}

/// The live dictionary resolver and scope fence for `app/main`, built the
/// public way (`shamir-db/tests/rename_repo_e2e/scope_util.rs`).
async fn live_scope(shamir: &ShamirDb, fields: &[&str]) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let db = shamir.get_db("app").expect("db exists");
    let repo = db.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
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
    (
        Rc::new(dict),
        ScopeTable {
            repo: "main".to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

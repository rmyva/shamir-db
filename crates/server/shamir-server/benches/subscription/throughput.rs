//! End-to-end throughput bench for Live Subscriptions v1.1.
//!
//! Wires the production stack — `ShamirDbHandler`, `SubscriptionRegistry`,
//! `bridge_task`, the changefeed broadcast — and drives an insert → push
//! frame delivery loop. The bench measures the WHOLE per-event path:
//! changefeed emit → broadcast deliver → de-intern → filter → payload →
//! `PushSink::try_push`. That's the cost a real client sees on every
//! delivered change.
//!
//! Each iteration builds a fresh DB + registry + subscription (`setup`,
//! untimed) then fires N inserts and drains N Events (`routine`, timed) —
//! `bench_batched_async`, mirroring the original `iter_custom` design where
//! only the insert+drain phase counted toward the measurement.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use bench_scale_tool::Harness;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;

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

use shamir_query_builder::batch::subscribe::{SourceBuilder, Subscribe};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;

use std::rc::Rc;

use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot, ScopeTable};
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionResultValue};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::TableRef;

use shamir_server::db_handler::{DbRequest, DbResponse, ShamirDbHandler};
use shamir_server::subscriptions::SubscriptionRegistry;

// ── CapturePush: drains delivered frames into an mpsc ──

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

async fn make_db_one_repo(db: &str, repo: &str, table: &str) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.unwrap();
    // `create_db`/`add_repo` (System-owned) persist ResourceMeta::owned_enforced
    // (owner-only 0o700) rather than the old open 0o777 default. `fixture_session()`
    // above is a regular ("alice") session, not a superuser, so it resolves to
    // Actor::User(principal64([0xAB; 16])) and needs ownership to pass the gate.
    let bench_user = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as(db, bench_user.clone())
        .await
        .expect("create_db");
    let cfg = RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table));
    shamir.add_repo_as(db, cfg, bench_user).await.unwrap();
    Arc::new(shamir)
}

/// Drain push frames from `rx` until `target` Event frames for `sub_id`
/// arrive (drops Ready/Gap/Closed/etc). Returns the number of events drained.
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

/// Fresh-per-iteration state: DB, handler, subscription, and drain receiver.
struct IterState {
    handler: ShamirDbHandler,
    resolver: Rc<dyn FieldResolver>,
    scope: ScopeTable,
    session: Session,
    conn: ConnectionServices,
    rx: UnboundedReceiver<Vec<u8>>,
    sub_id: u64,
}

/// Inserts per measured call.
///
/// Kept at 1: the harness (`bench-scale-tool`) owns repetition count via
/// `--calibrate`, so an artificial inner loop of N sequential single-row
/// inserts inside one timed call just inflates per-call cost without adding
/// signal. Each call fires ONE insert + drains ONE event — the cheap unit.
const N: usize = 1;

async fn setup_iter() -> IterState {
    // Fresh DB + registry per iter so subscription IDs don't pile up.
    let shamir = make_db_one_repo("app", "main", "messages").await;
    let handler = ShamirDbHandler::new(shamir.clone());
    let s = fixture_session();
    let (push, rx) = capture();
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = conn_with(push, registry.clone());

    // Subscribe with a value filter that matches every insert. The filter's
    // field target uses the live interner id for `thread_id`.
    let (resolver, scope) = live_scope(&shamir, &["thread_id", "body", "_id"]).await;
    let thread_id = resolver.field("thread_id").expect("thread_id resolves");
    let src = SourceBuilder::table(TableRef::with_repo("main", "messages"))
        .filter(Filter::Eq {
            field: FieldTarget::Source(IdPath::new(vec![thread_id]).expect("nonempty path")),
            value: FilterValue::Int(42),
        })
        .build();
    let sub_op = Subscribe::source(src).build();
    let mut sb = Batch::new();
    sb.id(1);
    sb.scopes([scope.clone()]);
    sb.subscribe("m", sub_op);
    let resp = decode(
        &handler
            .handle(&s, &encode(&execute_built("app", sb.build())), &conn)
            .await
            .unwrap(),
    );
    let sub_id = match resp {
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
        _ => panic!("expected Batch response"),
    };

    // Let the bridge attach to the changefeed.
    tokio::time::sleep(Duration::from_millis(80)).await;

    IterState {
        handler,
        session: s,
        conn,
        rx,
        sub_id,
        resolver,
        scope,
    }
}

async fn run_iter(mut state: IterState) {
    // Fire N inserts.
    for i in 0..N {
        let mut wb = Batch::new();
        wb.id((i as u64) + 100);
        wb.scopes([state.scope.clone()]);
        let op = insert("messages")
            .row(
                doc! { "_id" => format!("k{i}") }
                    .set("thread_id", 42_i64)
                    .unwrap()
                    .set("body", format!("msg-{i}"))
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
    let got = drain_events_for(&mut state.rx, state.sub_id, N, Duration::from_secs(10)).await;
    assert_eq!(got, N, "did not receive all events: got {got}/{N}");
    black_box(state.sub_id);
}

fn main() {
    let mut h = Harness::new("subscription_throughput", env!("CARGO_MANIFEST_DIR"));

    h.bench_batched_async(
        "subscription_bridge_throughput/single_sub_filtered_insert_1",
        setup_iter,
        run_iter,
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

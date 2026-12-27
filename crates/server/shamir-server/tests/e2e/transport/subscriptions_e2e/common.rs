//! Shared fixtures for the subscriptions e2e tests: push capture, sessions,
//! in-memory dbs, request codecs and push-frame helpers.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::{
    ConnectionServices, PreparedPush, PushRejected, PushSink,
};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionPush};

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_types::batch::BatchRequest;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_server::db_handler::{DbRequest, DbResponse};
use shamir_server::subscriptions::SubscriptionRegistry;

// ---------- capture-push: drains frames into an mpsc channel ----------

struct CapturePush {
    tx: UnboundedSender<Vec<u8>>,
}

impl PushSink for CapturePush {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        // If the receiver is dropped the test is over — ignore.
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

pub(crate) fn capture() -> (Arc<dyn PushSink>, UnboundedReceiver<Vec<u8>>) {
    let (tx, rx) = unbounded_channel();
    (Arc::new(CapturePush { tx }), rx)
}

// ---------- session / db fixtures ----------

pub(crate) fn user_session() -> Session {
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

pub(crate) async fn make_db_one_repo(db: &str, repo: &str, table: &str) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    shamir.create_db(db).await.expect("create_db");
    let cfg = RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table));
    shamir.add_repo(db, cfg).await.expect("add repo");
    // G.4c: new objects default to enforced (0o700, System). These tests run
    // subscribe/insert ops as a non-superuser user session (Actor::User), so
    // open the db + repo + table so the user can traverse and read/write.
    // The tests are about subscription semantics, not access control.
    let open = shamir_types::access::ResourceMeta::open();
    shamir
        .set_resource_meta(&shamir_types::access::ResourcePath::database(db), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&shamir_types::access::ResourcePath::store(db, repo), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::table(db, repo, table),
            &open,
        )
        .await
        .unwrap();
    Arc::new(shamir)
}

pub(crate) async fn make_db_two_repos(
    db: &str,
    repo_a: &str,
    table_a: &str,
    repo_b: &str,
    table_b: &str,
) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    shamir.create_db(db).await.expect("create_db");
    let cfg_a =
        RepoConfig::new(repo_a, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table_a));
    shamir.add_repo(db, cfg_a).await.expect("add repo a");
    let cfg_b =
        RepoConfig::new(repo_b, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table_b));
    shamir.add_repo(db, cfg_b).await.expect("add repo b");
    // G.4c: open the db + both repos + both tables so the non-superuser user
    // session can traverse them (these tests are about subscription semantics).
    let open = shamir_types::access::ResourceMeta::open();
    shamir
        .set_resource_meta(&shamir_types::access::ResourcePath::database(db), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::store(db, repo_a),
            &open,
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::store(db, repo_b),
            &open,
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::table(db, repo_a, table_a),
            &open,
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::table(db, repo_b, table_b),
            &open,
        )
        .await
        .unwrap();
    Arc::new(shamir)
}

// ---------- request encoding helpers ----------

pub(crate) fn encode(req: &DbRequest) -> Vec<u8> {
    wire_encode(req).expect("encode req")
}
pub(crate) fn decode(request: &DbRequest, bytes: &[u8]) -> DbResponse {
    // The numeric wire carries the typed grant union natively; resolve the
    // designated subscription slots request-directed (generic decode leaves
    // `QueryResult.value` raw until the request supplies the value kind).
    let mut response: DbResponse = wire_decode(bytes).expect("decode response");
    let DbRequest::Execute { batch, .. } = request else {
        return response;
    };
    if let DbResponse::Batch {
        response: batch_response,
    } = &mut response
    {
        for (slot, entry) in &batch.queries {
            if !matches!(
                &entry.op,
                shamir_query_types::batch::BatchOp::Subscribe(_)
                    | shamir_query_types::batch::BatchOp::Unsubscribe(_)
            ) {
                continue;
            }
            let Some(result) = batch_response.results.get_mut(slot) else {
                continue;
            };
            if result.value.is_some() {
                result
                    .resolve_value(
                        shamir_query_types::read::query_result::QueryResultValueKind::Grant,
                    )
                    .expect("grant slot resolves");
            }
        }
    }
    response
}

pub(crate) fn execute_built(db: &str, batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch,
    }
}

pub(crate) fn conn_with(
    push: Arc<dyn PushSink>,
    registry: Arc<SubscriptionRegistry>,
) -> ConnectionServices {
    ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry as Arc<dyn std::any::Any + Send + Sync>),
    }
}

/// Decode a `BatchResponse` from a successful `DbResponse::Batch` or panic.
pub(crate) fn unwrap_batch(resp: DbResponse) -> shamir_query_types::batch::BatchResponse {
    match resp {
        DbResponse::Batch { response } => response,
        other => panic!("expected DbResponse::Batch, got {:?}", other),
    }
}

/// Pull the `sub` id the server granted in `results[slot].value`.
pub(crate) fn sub_id_of(
    resp: &shamir_query_types::batch::BatchResponse,
    slot: shamir_query_types::read::OpSlot,
) -> u64 {
    use shamir_query_types::read::query_result::QueryResultValue;
    use shamir_query_types::subscription_wire::SubscriptionResultValue;
    let qr = resp
        .results
        .get(&slot)
        .unwrap_or_else(|| panic!("missing result for slot {:?}", slot));
    let v = qr.value.as_ref().expect("subscribe result has no `value`");
    match v {
        QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant)) => {
            grant.sub.expect("granted subscription id")
        }
        other => panic!(
            "subscribe result value is not a subscribe grant: {:?}",
            other
        ),
    }
}

/// FK1 — live dictionary resolver + scope fence for `(db, repo)`, the public
/// `write_domain().admit()` path (mirrors the cursor handler fixtures).
pub(crate) async fn repo_scope_dict(
    shamir: &ShamirDb,
    db: &str,
    repo: &str,
    names: &[&str],
) -> (
    std::rc::Rc<shamir_query_builder::dict::LocalFieldDictionary>,
    shamir_query_types::read::ScopeTable,
) {
    use shamir_query_builder::dict::LocalFieldDictionary;
    use shamir_query_types::read::{FieldId, ScopeTable};

    let db_handle = shamir.get_db(db).expect("db exists");
    let repo_handle = db_handle.get_repo(repo).expect("repo exists");
    let permit = repo_handle
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = repo_handle
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo_handle.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for name in names {
        let key = interner
            .touch_ind(name)
            .unwrap_or_else(|e| panic!("interner touch {name:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("interner issued a zero id");
        dict.touch(name, id).expect("dictionary touch failed");
    }
    (
        std::rc::Rc::new(dict),
        ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

/// Lower one textual spelling through `dict` into a wire [`FieldTarget`].
pub(crate) fn field_target(
    dict: &shamir_query_builder::dict::LocalFieldDictionary,
    name: &str,
) -> shamir_query_types::read::FieldTarget {
    use shamir_query_builder::write::FieldResolver;
    shamir_query_types::read::FieldTarget::Source(
        shamir_query_types::read::IdPath::new(vec![dict.field(name).expect("field in dictionary")])
            .expect("nonempty id path"),
    )
}

/// Wait up to `dur` for a single push frame.
pub(crate) async fn next_push(
    rx: &mut UnboundedReceiver<Vec<u8>>,
    dur: Duration,
) -> Option<SubscriptionPush> {
    let frame = timeout(dur, rx.recv()).await.ok().flatten()?;
    Some(decode_push(&frame).expect("decode push envelope"))
}

/// Wait for the first `Event` frame for `sub_id`, draining other kinds
/// (`Ready`, `Gap`, `Closed`, `SlowConsumer`) up to `dur` total.
pub(crate) async fn next_event_for(
    rx: &mut UnboundedReceiver<Vec<u8>>,
    sub_id: u64,
    dur: Duration,
) -> Option<SubscriptionPush> {
    let deadline = tokio::time::Instant::now() + dur;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return None;
        }
        let remaining = deadline - now;
        let env = next_push(rx, remaining).await?;
        if env.sub == sub_id && env.kind == PushKind::Event {
            return Some(env);
        }
        // Otherwise keep draining.
    }
}

/// Bridge tasks subscribe to the changefeed asynchronously after the
/// subscribe response is sent. Give them a moment to attach before the
/// next write batch fires events.
pub(crate) async fn settle() {
    tokio::time::sleep(Duration::from_millis(80)).await;
}

use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use shamir_collections::TMap;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::{ConnectionServices, PushRejected, PushSink};
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_types::batch::{BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::QueryResult;
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource, UnsubscribeOp};
use shamir_query_types::subscription_wire::decode_grant;
use shamir_query_types::subscription_wire::{
    SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::TableRef;

use crate::subscriptions::core::test_hooks::{ActivationHook, ACTIVATION_HOOK};
use crate::subscriptions::SubscriptionRegistry;

use crate::db_handler::subscribe_handler::{
    activate_subscriptions, ActivationRequest, CohortSelector,
};

fn activation_request<'a>(
    conn: &'a ConnectionServices,
    db: &'a Arc<ShamirDb>,
    batch: &'a shamir_query_types::batch::BatchRequest,
    codec: shamir_query_types::wire::preflight::BodyCodec,
) -> ActivationRequest<'a> {
    ActivationRequest {
        conn,
        db,
        db_name: "test_db",
        batch,
        actor: Actor::System,
        codec,
        selector: CohortSelector::DEFAULT,
    }
}

struct ActivationHookRelease(Arc<ActivationHook>);

impl Drop for ActivationHookRelease {
    fn drop(&mut self) {
        self.0.release.notify_one();
        self.0.bridge_release.add_permits(2);
        self.0.failing_release.notify_one();
        self.0.request_activation_release.notify_one();
    }
}

struct NoopPush;

impl PushSink for NoopPush {
    fn try_push(&self, _frame: Vec<u8>) -> Result<(), PushRejected> {
        Ok(())
    }
}

#[tokio::test]
async fn activate_subscriptions_injects_sub_id_into_response() {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    // The subscribed repo and table must exist: a bridge whose source is unavailable exits before
    // attaching, and the activation barrier then returns with the slot already released.
    db.create_db("test_db").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", repo_config).await.expect("add_repo");

    let registry = Arc::new(SubscriptionRegistry::new());
    let push: Arc<dyn PushSink> = Arc::new(NoopPush);

    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };

    let source = SubscriptionSource {
        table: TableRef {
            repo: "main".into(),
            table: "users".into(),
        },
        filter: None,
        events: Default::default(),
    };

    let subscribe_op = SubscribeOp {
        subscribe: vec![source],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    };

    let mut queries: TMap<OpSlot, QueryEntry> = Default::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Subscribe(subscribe_op),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let batch = BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    };

    let mut response = BatchResponse {
        id: 1,
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    response.results.insert(
        OpSlot(0),
        QueryResult::with_value(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::granted(1, 0),
        ))),
    );

    let activation_codec = shamir_query_types::wire::preflight::BodyCodec::Numeric;
    let activation = activate_subscriptions(
        activation_request(&conn, &db, &batch, activation_codec),
        &mut response,
    )
    .await;
    assert!(
        !activation.failed(),
        "activation must grant the subscription"
    );

    let qr = response
        .results
        .get(&OpSlot(0))
        .expect("my_sub result missing");
    let value = qr.value.as_ref().expect("value missing");
    let sub_id = match value {
        QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant)) => {
            grant.sub.expect("granted sub id")
        }
        other => panic!("expected subscribe grant, got {:?}", other),
    };
    assert_eq!(sub_id, 1, "first subscription should get sub_id = 1");
    assert_eq!(registry.count(), 1);
}

#[tokio::test]
async fn activate_subscriptions_enforces_per_connection_cap() {
    // Finding 2b-i: a connection already at its subscription cap must have
    // further Subscribe ops rejected (error injected into the alias result),
    // not silently accepted as new bridge tasks.
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    // The subscribed repo and table must exist: a bridge whose source is unavailable exits before
    // attaching, and the activation barrier then returns with the slot already released.
    db.create_db("test_db").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", repo_config).await.expect("add_repo");

    let registry = Arc::new(SubscriptionRegistry::with_cap(2));
    let push: Arc<dyn PushSink> = Arc::new(NoopPush);

    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };

    let make_source = || SubscriptionSource {
        table: TableRef {
            repo: "main".into(),
            table: "users".into(),
        },
        filter: None,
        events: Default::default(),
    };
    let make_op = || {
        BatchOp::Subscribe(SubscribeOp {
            subscribe: vec![make_source()],
            deliver: DeliverMode::Records,
            initial: false,
            from_version: None,
        })
    };

    // Three Subscribe ops in one batch; cap is 2 → the third is rejected.
    let mut queries: TMap<OpSlot, QueryEntry> = Default::default();
    for index in 0..3u64 {
        queries.insert(
            OpSlot(index),
            QueryEntry {
                op: make_op(),
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
    }

    let batch = BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    };

    let mut response = BatchResponse {
        id: 1,
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    for index in 0..3u64 {
        response.results.insert(
            OpSlot(index),
            QueryResult::with_value(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
                SubscribeGrant::granted(1, index),
            ))),
        );
    }

    let activation = activate_subscriptions(
        activation_request(
            &conn,
            &db,
            &batch,
            shamir_query_types::wire::preflight::BodyCodec::Numeric,
        ),
        &mut response,
    )
    .await;
    assert!(
        !activation.failed(),
        "cap-refused aliases still activate the rest"
    );

    // Exactly 2 subscriptions active (the cap); the 3rd was rejected.
    assert_eq!(registry.count(), 2, "cap must bound active subscriptions");

    // Count how many aliases carry a `sub` id vs an `error`.
    let mut granted = 0usize;
    let mut rejected = 0usize;
    for index in 0..3u64 {
        let qr = response.results.get(&OpSlot(index)).unwrap();
        if let Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant))) =
            qr.value.as_ref()
        {
            if grant.sub.is_some() {
                granted += 1;
            }
            if grant.error.is_some() {
                rejected += 1;
            }
        }
    }
    assert_eq!(granted, 2, "two subscriptions granted");
    assert_eq!(rejected, 1, "one subscription rejected at the cap");
}

/// Regression (finding 2b / former #513): a bridge task that exits on its
/// OWN must release its registry slot via the RAII `SubscriptionSlotGuard`,
/// not only on explicit `Unsubscribe`. Driven deterministically via an EMPTY
/// `subscribe` list (no authorized sources → early return); polled in a
/// bounded `yield_now()` retry loop instead of a flaky fixed `sleep`.
#[tokio::test]
async fn bridge_self_exit_releases_registry_slot() {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());

    let registry = Arc::new(SubscriptionRegistry::new());
    let push: Arc<dyn PushSink> = Arc::new(NoopPush);

    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };

    // Empty `subscribe` list → the bridge authorizes zero sources and returns
    // early. No explicit Unsubscribe is ever sent.
    let subscribe_op = SubscribeOp {
        subscribe: vec![],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    };

    let mut queries: TMap<OpSlot, QueryEntry> = Default::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Subscribe(subscribe_op),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let batch = BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    };

    let mut response = BatchResponse {
        id: 1,
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    response.results.insert(
        OpSlot(0),
        QueryResult::with_value(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::granted(1, 0),
        ))),
    );

    let mut activation = activate_subscriptions(
        activation_request(
            &conn,
            &db,
            &batch,
            shamir_query_types::wire::preflight::BodyCodec::Named,
        ),
        &mut response,
    )
    .await;
    assert!(
        !activation.failed(),
        "self-exit bridge grants the subscription"
    );
    // The ack was accepted in this fixture: release the activation gate exactly
    // like `finalize_reply` does before the socket write. The bridge awaits
    // `gate.wait()` right after signalling readiness, so without this release it
    // can never reach its self-exit and drop its slot guard.
    activation.release_ok();

    // The activation barrier waits for the bridge; a bridge that exits on its own (here: no
    // authorized source) has already dropped its slot guard by the time the ack is produced.
    // Poll anyway (bounded `yield_now`, no sleep) so a slow guard `Drop` cannot make this flaky.
    let mut released = false;
    for _ in 0..10_000 {
        if registry.count() == 0 {
            released = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        released,
        "self-exiting bridge task must release its registry slot (expected count 0, got {})",
        registry.count()
    );
}

async fn activation_revalidates_source(cap: Option<usize>, nested_vanish: bool) {
    struct RecordingPush {
        frames: std::sync::Mutex<Vec<Vec<u8>>>,
        pushed: tokio::sync::Notify,
    }
    impl PushSink for RecordingPush {
        fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
            self.frames.lock().expect("push mutex").push(frame);
            self.pushed.notify_one();
            Ok(())
        }
    }

    let db = Arc::new(ShamirDb::init_memory().await.expect("init db"));
    db.create_db("test_db").await.expect("create db");
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory())
            .add_table(TableConfig::new("users"))
            .add_table(TableConfig::new("vanish")),
    )
    .await
    .expect("add repo");
    let registry =
        Arc::new(cap.map_or_else(SubscriptionRegistry::new, SubscriptionRegistry::with_cap));
    let sink = Arc::new(RecordingPush {
        frames: std::sync::Mutex::new(Vec::new()),
        pushed: tokio::sync::Notify::new(),
    });
    let conn = ConnectionServices {
        conn_id: 3,
        push: Some(sink.clone()),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    let session = Session::new(
        [3; 16],
        "admin".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    );
    let handler = crate::db_handler::ShamirDbHandler::new(Arc::clone(&db));
    let scope = repo_scope(&db, "main").await;
    let mut batch = shamir_query_builder::batch::Batch::new();
    batch.scopes([scope]);
    batch.subscribe(
        "a_healthy",
        shamir_query_builder::batch::subscribe::Subscribe::table("users")
            .with_initial()
            .build(),
    );
    if nested_vanish {
        let mut inner = shamir_query_builder::batch::Batch::new();
        inner.subscribe(
            "z_vanish",
            shamir_query_builder::batch::subscribe::Subscribe::table("vanish").build(),
        );
        batch.sub_batch_no_bind("nested", inner.build());
    } else {
        batch.subscribe(
            "z_vanish",
            shamir_query_builder::batch::subscribe::Subscribe::table("vanish").build(),
        );
    }
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "test_db".into(),
        batch: batch.build(),
    };
    let encoded = wire_encode(&request).expect("encode request");
    let hook = Arc::new(ActivationHook::new());
    let _release_hook = ActivationHookRelease(Arc::clone(&hook));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut entered = Box::pin(hook.request_activation_entered.notified());
    entered.as_mut().enable();
    let handle = ACTIVATION_HOOK.scope(hook.clone(), handler.handle(&session, &encoded, &conn));
    let mut handle = Box::pin(handle);
    tokio::time::timeout_at(deadline, async {
        tokio::select! {
            _ = &mut entered => {},
            result = &mut handle => panic!("request completed before activation pause: {result:?}"),
        }
    })
    .await
    .expect("activation pause deadline");
    let reserved_count = cap.unwrap_or(if nested_vanish { 1 } else { 2 });
    assert_eq!(
        registry.count(),
        reserved_count,
        "expected reserved aliases before revalidation"
    );
    while hook
        .bridge_paused
        .load(std::sync::atomic::Ordering::Acquire)
        < reserved_count
    {
        tokio::time::timeout_at(deadline, hook.entered.notified())
            .await
            .expect("bridge pause deadline");
    }
    hook.bridge_release.add_permits(reserved_count);
    let mut gate_waiting = Box::pin(hook.waiting_on_request_gate.notified());
    gate_waiting.as_mut().enable();
    loop {
        if hook
            .request_gate_waiters
            .load(std::sync::atomic::Ordering::Acquire)
            >= reserved_count
        {
            break;
        }
        tokio::time::timeout_at(deadline, async {
            tokio::select! {
                _ = &mut gate_waiting => {},
                _ = sink.pushed.notified() => panic!("push escaped before request revalidation"),
            }
        })
        .await
        .expect("bridge request-gate wait deadline");
        gate_waiting = Box::pin(hook.waiting_on_request_gate.notified());
        gate_waiting.as_mut().enable();
    }
    db.get_db("test_db")
        .expect("test db")
        .drop_table("main", "vanish")
        .await
        .expect("drop source after preflight");
    hook.request_activation_release.notify_one();
    let bytes = tokio::time::timeout_at(deadline, handle)
        .await
        .expect("request completion deadline")
        .expect("handle request");
    let response: DbResponse = wire_decode(&bytes).expect("decode response");
    assert!(matches!(
        response,
        DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::InvalidRequest
    ));
    assert!(
        sink.frames.lock().expect("push mutex").is_empty(),
        "no subscription pushes escape"
    );
    tokio::time::timeout_at(deadline, async {
        while registry.count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("registry cleanup deadline");
}

#[tokio::test]
async fn activation_revalidates_reserved_source_via_request_handler() {
    activation_revalidates_source(None, false).await;
}

#[tokio::test]
async fn activation_revalidates_cap_skipped_source_via_request_handler() {
    activation_revalidates_source(Some(1), false).await;
}

#[tokio::test]
async fn activation_revalidates_nested_source_via_request_handler() {
    activation_revalidates_source(None, true).await;
}

// Typed grant projection: the numeric wire carries typed grants only; the
// frozen vectors below pin the granted and unsubscribe encodings.
// ---------------------------------------------------------------------------

/// Typed granted vector: `{9: {0: true, 1: 1, 2: 1}}`.
const TYPED_GRANTED_HEX: &str = "81098300c301010201";
/// Typed unsubscribe vector echoing the ORIGINAL unsigned id (u64::MAX).
const TYPED_UNSUB_MAX_HEX: &str = "810a8200c301cfffffffffffffffff";

pub(crate) fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

/// Seed a result value shaped like the pre-migration named grant map.
fn legacy_grant_value(pairs: Vec<(&str, QueryValue)>) -> QueryResultValue {
    let sub = pairs.iter().find_map(|(key, value)| {
        if *key == "sub" {
            if let QueryValue::Int(id) = value {
                return Some(*id as u64);
            }
        }
        None
    });
    QueryResultValue::Grant(SubscriptionResultValue::Subscribe(match sub {
        Some(sub) => SubscribeGrant::granted(1, sub),
        None => SubscribeGrant::refused(
            1,
            shamir_query_types::wire::WireFault::code(
                shamir_query_types::wire::WireFaultCode::InvalidRequest,
            ),
        ),
    }))
}

fn legacy_unsub_value(sub_id: i64) -> QueryResultValue {
    QueryResultValue::Grant(SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(
        sub_id as u64,
    )))
}

fn subscribe_op() -> SubscribeOp {
    SubscribeOp {
        subscribe: vec![SubscriptionSource {
            table: TableRef {
                repo: "main".into(),
                table: "users".into(),
            },
            filter: None,
            events: Default::default(),
        }],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    }
}

fn batch_with_ops(ops: Vec<(&str, BatchOp)>) -> BatchRequest {
    let mut queries: TMap<OpSlot, QueryEntry> = Default::default();
    for (index, (_alias, op)) in ops.into_iter().enumerate() {
        queries.insert(
            OpSlot(index as u64),
            QueryEntry {
                op,
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
    }
    BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    }
}

fn response_with_results(entries: Vec<(&str, Option<QueryResultValue>, bool)>) -> BatchResponse {
    let mut results: TMap<OpSlot, QueryResult> = Default::default();
    for (index, (_alias, value, skipped)) in entries.into_iter().enumerate() {
        results.insert(
            OpSlot(index as u64),
            QueryResult {
                value,
                skipped,
                ..Default::default()
            },
        );
    }
    BatchResponse {
        id: 1,
        results,
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 5,
        transaction: None,
        interner_delta: Default::default(),
    }
}

/// The live wire scope fence for `test_db`/`repo` (subscribe sources are
/// row-bearing, so the batch must carry the repo scope).
async fn repo_scope(db: &Arc<ShamirDb>, repo: &str) -> shamir_query_types::read::ScopeTable {
    let instance = db
        .get_db("test_db")
        .expect("test db")
        .get_repo(repo)
        .unwrap();
    let permit = instance
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    shamir_query_types::read::ScopeTable {
        repo: repo.to_string(),
        incarnation: fence.incarnation.to_vec(),
    }
}

pub(crate) async fn sub_db_with_cap(
    cap: usize,
) -> (Arc<ShamirDb>, Arc<SubscriptionRegistry>, ConnectionServices) {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", repo_config).await.expect("add_repo");
    let registry = Arc::new(SubscriptionRegistry::with_cap(cap));
    let push: Arc<dyn PushSink> = Arc::new(NoopPush);
    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    (db, registry, conn)
}

/// Grant one live subscription (sub 1) through the named path, keep it active.
async fn grant_first_subscription(db: &Arc<ShamirDb>, conn: &ConnectionServices) {
    let batch = batch_with_ops(vec![("s", BatchOp::Subscribe(subscribe_op()))]);
    let mut response = response_with_results(vec![(
        "s",
        Some(legacy_grant_value(vec![("sub", QueryValue::Int(1))])),
        false,
    )]);
    let mut activation = activate_subscriptions(
        activation_request(conn, db, &batch, BodyCodec::Named),
        &mut response,
    )
    .await;
    assert!(!activation.failed());
    activation.release_ok();
}

/// Byte oracle under the numeric contract: the projected reply equals the
/// encoding of the reply whose slot values ARE the produced typed grants,
/// the legacy named grant channel is absent, and a given frozen vector
/// occurs exactly once and decodes to the produced grant.
fn assert_slot_substitution(
    response: &BatchResponse,
    grants: &[(OpSlot, SubscriptionResultValue)],
    typed_hex: Option<&str>,
) {
    let unprojected = encode_reply(
        &DbResponse::Batch {
            response: response.clone(),
        },
        BodyCodec::Numeric,
    )
    .expect("encode unprojected");
    assert!(
        !unprojected
            .windows(b"subscription_grant".len())
            .any(|w| w == b"subscription_grant"),
        "no legacy named grant channel on the numeric wire"
    );
    if let Some(typed_hex) = typed_hex {
        let typed = hex_bytes(typed_hex);
        let first = unprojected
            .windows(typed.len())
            .position(|w| w == typed)
            .expect("typed grant bytes present in the numeric reply");
        assert!(
            !unprojected[first + 1..]
                .windows(typed.len())
                .any(|w| w == typed),
            "typed grant bytes must occur exactly once"
        );
        let decoded = decode_grant(&typed).expect("typed grant decodes");
        let (_, produced) = grants.first().expect("one grant");
        assert_eq!(&decoded, produced, "frozen vector must equal the grant");
    }
    let mut expected_response = response.clone();
    for (slot, produced) in grants {
        if let Some(qr) = expected_response.results.get_mut(slot) {
            qr.value = Some(QueryResultValue::Grant(produced.clone()));
        }
    }
    let expected = encode_reply(
        &DbResponse::Batch {
            response: expected_response,
        },
        BodyCodec::Numeric,
    )
    .expect("encode expected");
    let projected = crate::db_handler::subscribe_handler::project_reply_bytes(
        response,
        grants,
        BodyCodec::Numeric,
    )
    .expect("encode projected");
    assert_eq!(projected, expected, "substitution must be slot-exact");
}

async fn activate_numeric(
    db: &Arc<ShamirDb>,
    conn: &ConnectionServices,
    batch: &BatchRequest,
    response: &mut BatchResponse,
) -> crate::db_handler::subscribe_handler::SubscriptionActivation {
    activate_subscriptions(
        activation_request(conn, db, batch, BodyCodec::Numeric),
        response,
    )
    .await
}

#[tokio::test]
async fn typed_grant_projection_is_slot_exact_for_a_granted_subscribe() {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let batch = batch_with_ops(vec![("s", BatchOp::Subscribe(subscribe_op()))]);
    let mut response = response_with_results(vec![(
        "s",
        Some(legacy_grant_value(vec![("sub", QueryValue::Int(1))])),
        false,
    )]);
    let activation = activate_numeric(&db, &conn, &batch, &mut response).await;
    assert!(!activation.failed());
    assert_eq!(registry.count(), 1);
    let grants = activation.grants().to_vec();
    assert_eq!(grants.len(), 1);
    assert_slot_substitution(&response, &grants, Some(TYPED_GRANTED_HEX));
}

#[tokio::test]
async fn typed_grant_projection_carries_the_cap_refusal_without_a_sub() {
    let (db, registry, conn) = sub_db_with_cap(0).await;
    let batch = batch_with_ops(vec![("s", BatchOp::Subscribe(subscribe_op()))]);
    let mut response = response_with_results(vec![(
        "s",
        Some(legacy_grant_value(vec![(
            "error",
            QueryValue::Str("subscription limit reached (0 per connection)".into()),
        )])),
        false,
    )]);
    let activation = activate_numeric(&db, &conn, &batch, &mut response).await;
    assert!(!activation.failed());
    assert_eq!(
        registry.count(),
        0,
        "a cap-refused subscribe reserves nothing"
    );
    let grants = activation.grants().to_vec();
    let SubscriptionResultValue::Subscribe(grant) = &grants[0].1 else {
        panic!("subscribe grant")
    };
    assert!(
        grant.sub.is_none() && grant.error.is_some(),
        "refusal has error, no id"
    );
    assert_slot_substitution(&response, &grants, None);
}

#[tokio::test]
async fn typed_unsubscribe_grant_echoes_the_original_unsigned_id() {
    // The named value carries the historical `as i64` cast (-1 at u64::MAX); the typed
    // grant must echo the ORIGINAL u64 — never a negative or rounded projection.
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let batch = batch_with_ops(vec![(
        "u",
        BatchOp::Unsubscribe(UnsubscribeOp {
            unsubscribe: u64::MAX,
        }),
    )]);
    let mut response = response_with_results(vec![("u", Some(legacy_unsub_value(-1)), false)]);
    let activation = activate_numeric(&db, &conn, &batch, &mut response).await;
    assert!(!activation.failed());
    let grants = activation.grants().to_vec();
    let SubscriptionResultValue::Unsubscribe(grant) = &grants[0].1 else {
        panic!("unsubscribe grant")
    };
    assert_eq!(
        grant.sub_id,
        u64::MAX,
        "the original unsigned id is preserved"
    );
    assert_slot_substitution(&response, &grants, Some(TYPED_UNSUB_MAX_HEX));
    assert_eq!(registry.count(), 0);
}

#[tokio::test]
async fn skipped_or_filtered_subscribe_registers_no_bridge_and_no_grant() {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let batch = batch_with_ops(vec![("s", BatchOp::Subscribe(subscribe_op()))]);
    // Skipped (`when=false`): the op did NOT run.
    let mut response = response_with_results(vec![("s", None, true)]);
    let activation = activate_numeric(&db, &conn, &batch, &mut response).await;
    assert!(!activation.failed() && registry.count() == 0 && activation.grants().is_empty());
    // Filtered (`return_result=false`): executed but suppressed.
    let mut response = response_with_results(vec![("s", None, false)]);
    let activation = activate_numeric(&db, &conn, &batch, &mut response).await;
    assert!(!activation.failed(), "no bridge for a filtered sibling");
    assert_eq!(registry.count(), 0, "a filtered sibling spawns no bridge");
    assert!(
        activation.grants().is_empty(),
        "no grant for a filtered sibling"
    );
}

#[tokio::test]
async fn unsubscribe_result_suppression_rules() {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    grant_first_subscription(&db, &conn).await;
    assert_eq!(registry.count(), 1);
    let batch = batch_with_ops(vec![(
        "u",
        BatchOp::Unsubscribe(UnsubscribeOp { unsubscribe: 1 }),
    )]);
    // Executed but SUPPRESSED (value cleared, not skipped): removal happens.
    let mut response = response_with_results(vec![("u", None, false)]);
    let activation = activate_numeric(&db, &conn, &batch, &mut response).await;
    assert!(!activation.failed());
    assert_eq!(registry.count(), 0, "the executed unsubscribe deactivates");
    assert_eq!(
        activation.grants().len(),
        1,
        "the executed unsubscribe keeps its grant"
    );
    // Re-grant, then a SKIPPED unsubscribe: removes nothing.
    grant_first_subscription(&db, &conn).await;
    assert_eq!(registry.count(), 1);
    let mut response = response_with_results(vec![("u", None, true)]);
    let activation = activate_numeric(&db, &conn, &batch, &mut response).await;
    assert!(!activation.failed());
    assert_eq!(registry.count(), 1, "a skipped unsubscribe removes nothing");
    assert!(activation.grants().is_empty());
}

#[tokio::test]
async fn two_aliases_one_cap_refusal_keeps_both_outcomes() {
    let (db, registry, conn) = sub_db_with_cap(1).await;
    let batch = batch_with_ops(vec![
        ("a", BatchOp::Subscribe(subscribe_op())),
        ("b", BatchOp::Subscribe(subscribe_op())),
    ]);
    let granted = Some(legacy_grant_value(vec![("sub", QueryValue::Int(1))]));
    let mut response =
        response_with_results(vec![("a", granted.clone(), false), ("b", granted, false)]);
    let activation = activate_numeric(&db, &conn, &batch, &mut response).await;
    assert!(!activation.failed());
    assert_eq!(registry.count(), 1, "exactly the cap is reserved");
    let grants = activation.grants().to_vec();
    assert_eq!(grants.len(), 2);
    let granted_count = grants
        .iter()
        .filter(|(_, v)| matches!(v, SubscriptionResultValue::Subscribe(g) if g.sub.is_some()))
        .count();
    let refused_count = grants
        .iter()
        .filter(|(_, v)| matches!(v, SubscriptionResultValue::Subscribe(g) if g.error.is_some()))
        .count();
    assert_eq!(
        (granted_count, refused_count),
        (1, 1),
        "one granted, one cap refusal"
    );
}

#[tokio::test]
async fn abort_removes_every_reservation_of_this_request() {
    // Cancel / failed-encode / oversize cleanup mechanics: zero slots afterwards.
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let batch = batch_with_ops(vec![
        ("a", BatchOp::Subscribe(subscribe_op())),
        ("b", BatchOp::Subscribe(subscribe_op())),
    ]);
    let granted = Some(legacy_grant_value(vec![("sub", QueryValue::Int(1))]));
    let mut response =
        response_with_results(vec![("a", granted.clone(), false), ("b", granted, false)]);
    let mut activation = activate_subscriptions(
        activation_request(&conn, &db, &batch, BodyCodec::Named),
        &mut response,
    )
    .await;
    assert_eq!(registry.count(), 2);
    activation.abort();
    assert_eq!(
        registry.count(),
        0,
        "abort removes ALL of this request's reservations"
    );
}

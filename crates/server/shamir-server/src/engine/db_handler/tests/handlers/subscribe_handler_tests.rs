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
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_types::batch::{
    BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry, ResultEncoding,
};
use shamir_query_types::read::QueryResult;
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource};
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::TableRef;

use crate::subscriptions::core::test_hooks::{ActivationHook, ACTIVATION_HOOK};
use crate::subscriptions::SubscriptionRegistry;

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

    let mut queries: TMap<String, QueryEntry> = Default::default();
    queries.insert(
        "my_sub".to_string(),
        QueryEntry {
            op: BatchOp::Subscribe(subscribe_op),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let batch = BatchRequest {
        id: QueryValue::Int(1),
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
        result_encoding: ResultEncoding::default(),
    };

    let mut response = BatchResponse {
        id: QueryValue::Int(1),
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    let mut initial_value = new_map();
    initial_value.insert("subscription_grant".to_string(), QueryValue::Bool(true));
    initial_value.insert("sources_count".to_string(), QueryValue::Int(1));
    response.results.insert(
        "my_sub".to_string(),
        QueryResult::with_value(QueryValue::Map(initial_value)),
    );

    let response_codec = shamir_query_types::wire::preflight::BodyCodec::Numeric;
    let activation_codec = match response_codec {
        shamir_query_types::wire::preflight::BodyCodec::Named => {
            shamir_query_types::wire::preflight::BodyCodec::Named
        }
        shamir_query_types::wire::preflight::BodyCodec::Numeric => {
            shamir_query_types::wire::preflight::BodyCodec::Named
        }
    };
    crate::db_handler::subscribe_handler::activate_subscriptions(
        &conn,
        &db,
        "test_db",
        &batch,
        &mut response,
        Actor::System,
        activation_codec,
    )
    .await;

    let qr = response
        .results
        .get("my_sub")
        .expect("my_sub result missing");
    let value = qr.value.as_ref().expect("value missing");
    let sub_id = match value {
        QueryValue::Map(m) => match m.get("sub") {
            Some(QueryValue::Int(id)) => *id as u64,
            other => panic!("expected sub field as Int, got {:?}", other),
        },
        other => panic!("expected Map value, got {:?}", other),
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
    let mut queries: TMap<String, QueryEntry> = Default::default();
    for alias in ["s1", "s2", "s3"] {
        queries.insert(
            alias.to_string(),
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
        id: QueryValue::Int(1),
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
        result_encoding: ResultEncoding::default(),
    };

    let mut response = BatchResponse {
        id: QueryValue::Int(1),
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    for alias in ["s1", "s2", "s3"] {
        let mut v = new_map();
        v.insert("subscription_grant".to_string(), QueryValue::Bool(true));
        response.results.insert(
            alias.to_string(),
            QueryResult::with_value(QueryValue::Map(v)),
        );
    }

    crate::db_handler::subscribe_handler::activate_subscriptions(
        &conn,
        &db,
        "test_db",
        &batch,
        &mut response,
        Actor::System,
        shamir_query_types::wire::preflight::BodyCodec::Named,
    )
    .await;

    // Exactly 2 subscriptions active (the cap); the 3rd was rejected.
    assert_eq!(registry.count(), 2, "cap must bound active subscriptions");

    // Count how many aliases carry a `sub` id vs an `error`.
    let mut granted = 0usize;
    let mut rejected = 0usize;
    for alias in ["s1", "s2", "s3"] {
        let qr = response.results.get(alias).unwrap();
        if let Some(QueryValue::Map(m)) = qr.value.as_ref() {
            if m.get("sub").is_some() {
                granted += 1;
            }
            if m.get("error").is_some() {
                rejected += 1;
            }
        }
    }
    assert_eq!(granted, 2, "two subscriptions granted");
    assert_eq!(rejected, 1, "one subscription rejected at the cap");
}

/// Regression (finding 2b / former #513): when a bridge task exits on its OWN
/// — natural completion, internal error, or the CRIT-5 all-sources-denied
/// abort — WITHOUT any explicit client `Unsubscribe`, its registry slot must
/// be released. Before the RAII `SubscriptionSlotGuard` fix the `active`
/// counter and `subs` entry were only ever decremented by `remove()` /
/// `close_all()`, so a self-exiting bridge permanently leaked its slot for the
/// life of the connection.
///
/// We drive the self-exit deterministically via an EMPTY `subscribe` list:
/// `bridge_task` builds no authorized sources and returns early
/// (`authorized_sources.is_empty()`), so the bridge finishes almost
/// immediately with no dependency on a live changefeed. Synchronisation avoids
/// a flaky fixed `sleep`: we poll `registry.count()` in a bounded
/// `yield_now()` retry loop — the guard's `Drop` fires as soon as the spawned
/// task is scheduled and completes, and yielding hands the runtime back to it.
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

    let mut queries: TMap<String, QueryEntry> = Default::default();
    queries.insert(
        "self_exit".to_string(),
        QueryEntry {
            op: BatchOp::Subscribe(subscribe_op),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let batch = BatchRequest {
        id: QueryValue::Int(1),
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
        result_encoding: ResultEncoding::default(),
    };

    let mut response = BatchResponse {
        id: QueryValue::Int(1),
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    let mut v = new_map();
    v.insert("subscription_grant".to_string(), QueryValue::Bool(true));
    response.results.insert(
        "self_exit".to_string(),
        QueryResult::with_value(QueryValue::Map(v)),
    );

    crate::db_handler::subscribe_handler::activate_subscriptions(
        &conn,
        &db,
        "test_db",
        &batch,
        &mut response,
        Actor::System,
        shamir_query_types::wire::preflight::BodyCodec::Named,
    )
    .await;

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
        "self-exiting bridge task must release its registry slot (count back to 0)"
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
    let mut batch = shamir_query_builder::batch::Batch::new();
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
    let encoded = rmp_serde::to_vec_named(&request).expect("encode request");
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
    let response: DbResponse = rmp_serde::from_slice(&bytes).expect("decode response");
    assert!(matches!(
        response,
        DbResponse::Error { ref code, ref message }
            if code == "unknown_table" && message == "table is unavailable"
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

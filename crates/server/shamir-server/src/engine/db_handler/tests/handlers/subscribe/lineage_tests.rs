use std::sync::Arc;

use shamir_connect::server::conn_services::{
    ConnectionServices, PreparedPush, PushRejected, PushSink,
};
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse, ExecPolicy, QueryEntry};
use shamir_query_types::read::{query_result::QueryResultValue, OpSlot, QueryResult};
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource};
use shamir_query_types::subscription_wire::{SubscribeGrant, SubscriptionResultValue};
use shamir_query_types::TableRef;

use crate::db_handler::subscribe_handler::{activate_subscriptions, ActivationRequest};
use crate::subscriptions::SubscriptionRegistry;

struct NoopPush;

impl PushSink for NoopPush {
    fn prepare_push(&self, _frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        Ok(Box::new(|| Ok(())))
    }
}

#[tokio::test]
async fn ordinary_user_subscribe_grant_contains_live_repository_identity() {
    let db = Arc::new(ShamirDb::init_memory().await.expect("init db"));
    let actor = Actor::User(1);
    db.create_db_as("grant_db", actor.clone())
        .await
        .expect("create db");
    db.add_repo_as(
        "grant_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
        actor.clone(),
    )
    .await
    .expect("add repo");

    let repo = db
        .get_db("grant_db")
        .expect("database")
        .get_repo("main")
        .expect("repo");
    let identity = repo.repo_identity().await.expect("repo identity");
    let expected_lineage: String = identity
        .lineage_id
        .iter()
        .flat_map(|byte| {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            [HEX[(byte >> 4) as usize], HEX[(byte & 0x0f) as usize]]
        })
        .map(char::from)
        .collect();

    let registry = Arc::new(SubscriptionRegistry::new());
    let push: Arc<dyn PushSink> = Arc::new(NoopPush);
    let conn = ConnectionServices {
        conn_id: 11,
        push: Some(push),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    let mut queries: shamir_collections::TMap<OpSlot, QueryEntry> = Default::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Subscribe(SubscribeOp {
                incarnations: false,
                subscribe: vec![SubscriptionSource {
                    table: TableRef::with_repo("main", "users"),
                    filter: None,
                    events: Default::default(),
                }],
                deliver: DeliverMode::Records,
                initial: false,
                from_version: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let batch = BatchRequest::default().with_queries(queries);
    let mut response = BatchResponse::default().with_result(
        OpSlot(0),
        QueryResult::with_value(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::granted(1, 0),
        ))),
    );
    let activation = activate_subscriptions(
        ActivationRequest {
            conn: &conn,
            db: &db,
            db_name: "grant_db",
            batch: &batch,
            actor,
            policy: ExecPolicy::EMBEDDED,
            liveness: None,
        },
        &mut response,
    )
    .await;
    assert!(!activation.failed());
    let [(OpSlot(0), SubscriptionResultValue::Subscribe(grant))] = activation.grants() else {
        panic!("one subscribe grant expected")
    };
    let expected_lineage = expected_lineage.as_str();
    assert_eq!(grant.lineage_id.as_deref(), Some(expected_lineage));
    assert_eq!(grant.history_epoch, Some(identity.history_epoch));
}

/// Actor::System must retain the old grant shape.
#[tokio::test]
async fn privileged_subscribe_grant_keeps_identity_absent() {
    let db = Arc::new(ShamirDb::init_memory().await.expect("init db"));
    db.create_db("grant_db").await.expect("create db");
    db.add_repo(
        "grant_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .expect("add repo");
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = ConnectionServices {
        conn_id: 12,
        push: Some(Arc::new(NoopPush)),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    let mut queries: shamir_collections::TMap<OpSlot, QueryEntry> = Default::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Subscribe(SubscribeOp {
                incarnations: false,
                subscribe: vec![SubscriptionSource {
                    table: TableRef::with_repo("main", "users"),
                    filter: None,
                    events: Default::default(),
                }],
                deliver: DeliverMode::Records,
                initial: false,
                from_version: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let batch = BatchRequest::default().with_queries(queries);
    let mut response = BatchResponse::default().with_result(
        OpSlot(0),
        QueryResult::with_value(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::granted(1, 0),
        ))),
    );
    let activation = activate_subscriptions(
        ActivationRequest {
            conn: &conn,
            db: &db,
            db_name: "grant_db",
            batch: &batch,
            actor: Actor::System,
            policy: ExecPolicy::EMBEDDED,
            liveness: None,
        },
        &mut response,
    )
    .await;
    assert!(!activation.failed());
    let [(OpSlot(0), SubscriptionResultValue::Subscribe(grant))] = activation.grants() else {
        panic!("one subscribe grant expected")
    };
    assert!(grant.lineage_id.is_none());
    assert!(grant.history_epoch.is_none());
}
#[test]
fn grant_identity_constructor_encodes_lowercase_hex() {
    let grant = SubscribeGrant::granted(1, 9).with_identity([0xab; 16], 7);
    assert_eq!(
        grant.lineage_id.as_deref(),
        Some("abababababababababababababababab")
    );
    assert_eq!(grant.history_epoch, Some(7));
}

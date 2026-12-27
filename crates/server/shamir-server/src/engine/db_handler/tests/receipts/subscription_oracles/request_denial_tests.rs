//! Oracle set 2 (brief 464) — whole-request subscription denial, BOTH
//! alias orders: a subscribe whose source cannot be resolved denies the
//! whole request (the fixed table refusal), whether it precedes or
//! follows the granted subscribe. The mid-activation variant (the source
//! vanishes AFTER the bridges attach) is already covered by
//! `activation_revalidates_*_via_request_handler` in
//! `tests/handlers/subscribe_handler_tests.rs`.

use std::sync::{Arc, Mutex};

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::{
    ConnectionServices, PreparedPush, PushRejected, PushSink,
};
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::Subscribe;
use shamir_query_builder::batch::Batch;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};

use crate::db_handler::handler::ShamirDbHandler;
use crate::db_handler::tests::handlers::scope_helpers::repo_scope_and_dict;
use crate::subscriptions::SubscriptionRegistry;

fn admin_session(seed: u8) -> Session {
    Session::new(
        [seed; 16],
        "admin".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

struct RecordingPush {
    frames: Mutex<Vec<Vec<u8>>>,
}

impl PushSink for RecordingPush {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let frames = &self.frames;
        let mut retained = Some(frame);
        Ok(Box::new(move || {
            let frame = retained.take().ok_or(PushRejected)?;
            frames.lock().expect("push mutex").push(frame);
            Ok(())
        }))
    }
}

async fn denial_fixture() -> (
    Arc<ShamirDb>,
    Arc<SubscriptionRegistry>,
    Arc<RecordingPush>,
    ConnectionServices,
) {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", repo_config).await.expect("add_repo");
    let registry = Arc::new(SubscriptionRegistry::new());
    let sink = Arc::new(RecordingPush {
        frames: Mutex::new(Vec::new()),
    });
    let conn = ConnectionServices {
        conn_id: 2,
        push: Some(sink.clone() as Arc<dyn PushSink>),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    (db, registry, sink, conn)
}

async fn whole_request_denial(denied_first: bool) {
    let session = admin_session(21);
    let (db, registry, sink, conn) = denial_fixture().await;
    let handler = ShamirDbHandler::new(db.clone());
    let (_dict, scope) = repo_scope_and_dict(&db, "test_db", "main", &[]).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    if denied_first {
        batch.subscribe("z_missing", Subscribe::table("missing").build());
        batch.subscribe("a_users", Subscribe::table("users").build());
    } else {
        batch.subscribe("a_users", Subscribe::table("users").build());
        batch.subscribe("z_missing", Subscribe::table("missing").build());
    }
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "test_db".into(),
        batch: batch.build(),
    };
    let encoded = wire_encode(&request).expect("encode request");
    let bytes = handler
        .handle(&session, &encoded, &conn)
        .await
        .expect("handle request");
    let response: DbResponse = wire_decode(&bytes).expect("decode response");
    assert!(
        matches!(
            &response,
            DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::UnknownTable
        ),
        "the whole request is denied by the fixed refusal, in either alias order"
    );
    assert!(
        sink.frames.lock().expect("push mutex").is_empty(),
        "no grant leaves: no bridge frame ever reaches the connection"
    );
    assert_eq!(
        registry.count(),
        0,
        "zero slots remain: no bridge was spawned or every spawn was removed"
    );
}

#[tokio::test]
async fn whole_request_denied_when_the_denied_source_precedes_the_granted_subscribe() {
    whole_request_denial(true).await;
}

#[tokio::test]
async fn whole_request_denied_when_the_denied_source_follows_the_granted_subscribe() {
    whole_request_denial(false).await;
}

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::read::receipts::{BackupReceiptDto, TypedReplyDto};
use shamir_query_types::read::QueryRecord;

use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::query::batch::{AdminExecutor, BatchOp};
use crate::query::read::QueryResult;
use crate::shamir_db::execute::admin_dispatch::ShamirAdminExecutor;
use crate::types::common::new_map;
use crate::types::value::QueryValue;
use crate::{OnlineBackupAdminError, OnlineBackupAdminPort, ShamirDb};

#[tokio::test]
async fn ordinary_empty_batch_response_never_contains_dictionary_entries() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("ambient_test").await.unwrap();
    shamir
        .add_repo(
            "ambient_test",
            RepoConfig::new("secret", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("items")),
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &ResourcePath::database("ambient_test"),
            &ResourceMeta::open(),
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &ResourcePath::store("ambient_test", "secret"),
            &ResourceMeta {
                owner: Actor::User(1),
                group: None,
                mode: 0o700,
            },
        )
        .await
        .unwrap();

    let mut batch = Batch::new();
    batch.id(0);
    let mut request = batch.try_build().expect("batch request encoding");
    request.interner_epochs.insert("secret".into(), 0);

    // Positive control: database and store both permit this actor.
    shamir
        .set_resource_meta(
            &ResourcePath::store("ambient_test", "secret"),
            &ResourceMeta::open(),
        )
        .await
        .unwrap();
    assert!(shamir
        .execute_as(Actor::User(2), "ambient_test", &request)
        .await
        .is_ok());

    // DB remains readable, but Store access is denied.
    shamir
        .set_resource_meta(
            &ResourcePath::store("ambient_test", "secret"),
            &ResourceMeta {
                owner: Actor::User(1),
                group: None,
                mode: 0o700,
            },
        )
        .await
        .unwrap();
    let response = shamir
        .execute_as(Actor::User(2), "ambient_test", &request)
        .await
        .expect("denied ambient repositories are skipped");
    assert!(response.interner_delta.is_empty());
}

/// Stub port: counts every call and answers the complete named records the
/// server registry emits for all three online-backup ops.
#[derive(Default)]
struct BackupPortStub {
    calls: AtomicUsize,
}

#[async_trait]
impl OnlineBackupAdminPort for BackupPortStub {
    async fn start(&self, to: String) -> Result<QueryValue, OnlineBackupAdminError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut value = new_map();
        value.insert("backup_id".into(), QueryValue::Str("ob-1".into()));
        value.insert("destination".into(), QueryValue::Str(to));
        Ok(QueryValue::Map(value))
    }

    async fn status(&self) -> Result<QueryValue, OnlineBackupAdminError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut progress = new_map();
        progress.insert("stage".into(), QueryValue::Str("Idle".into()));
        progress.insert("started_at_unix_ns".into(), QueryValue::Str("0".into()));
        progress.insert("per_repo".into(), QueryValue::List(Vec::new()));
        let mut value = new_map();
        value.insert("backup_id".into(), QueryValue::Str("ob-1".into()));
        value.insert("destination".into(), QueryValue::Str("/backups".into()));
        value.insert("started_at_unix_ns".into(), QueryValue::Str("0".into()));
        value.insert("running".into(), QueryValue::Bool(false));
        value.insert("cancel_requested".into(), QueryValue::Bool(false));
        value.insert("stage".into(), QueryValue::Str("Idle".into()));
        value.insert("progress".into(), QueryValue::Map(progress));
        value.insert("excluded_repos".into(), QueryValue::List(Vec::new()));
        value.insert("repos_in_snapshot".into(), QueryValue::Int(0));
        value.insert("repos_created_during".into(), QueryValue::Int(0));
        Ok(QueryValue::Map(value))
    }

    async fn cancel(&self) -> Result<QueryValue, OnlineBackupAdminError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut value = new_map();
        value.insert("cancelled".into(), QueryValue::Bool(false));
        Ok(QueryValue::Map(value))
    }
}

async fn backup_executor(actor: Actor, stub: Arc<BackupPortStub>) -> ShamirAdminExecutor {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.set_online_backup_admin_port(stub as Arc<dyn OnlineBackupAdminPort>);
    ShamirAdminExecutor {
        shamir,
        db_name: "app".into(),
        actor,
        repo_admin_observer: None,
        pinned: Default::default(),
        claim: Default::default(),
    }
}

async fn assert_online_backup_gate(op: BatchOp, expected_kind: u8) {
    let stub = Arc::new(BackupPortStub::default());
    let executor = backup_executor(Actor::User(7), Arc::clone(&stub)).await;
    let error = executor
        .execute_admin(&op)
        .await
        .expect_err("a non-admin actor must be refused");
    assert_eq!(error.code(), Some("access_denied"), "{error:?}");
    assert_eq!(
        stub.calls.load(Ordering::SeqCst),
        0,
        "the port must not be resolved or called for a non-admin actor"
    );
    for actor in [Actor::System, Actor::Admin(9)] {
        let executor = backup_executor(actor, Arc::clone(&stub)).await;
        let result: QueryResult = executor
            .execute_admin(&op)
            .await
            .unwrap_or_else(|e| panic!("an admin actor must reach the port, got {e:?}"));
        let [QueryRecord::TypedReply(dto)] = result.records.as_slice() else {
            panic!(
                "the backup reply must be one typed id-27 record, got {:?}",
                result.records
            );
        };
        let TypedReplyDto::BackupReceipt(receipt) = &**dto else {
            panic!("the backup reply must carry id 27, got {dto:?}");
        };
        let kind = match receipt {
            BackupReceiptDto::Start(_) => 0,
            BackupReceiptDto::Status(_) => 1,
            BackupReceiptDto::Cancel(_) => 2,
        };
        assert_eq!(kind, expected_kind, "op-kind must match the producing op");
    }
    assert_eq!(stub.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn online_backup_start_refuses_non_admin_before_port() {
    assert_online_backup_gate(ddl::start_backup("/backups"), 0).await;
}

#[tokio::test]
async fn online_backup_status_refuses_non_admin_before_port() {
    assert_online_backup_gate(ddl::backup_status(), 1).await;
}

#[tokio::test]
async fn online_backup_cancel_refuses_non_admin_before_port() {
    assert_online_backup_gate(ddl::cancel_backup(), 2).await;
}

#[tokio::test]
async fn create_repo_on_missing_database_is_typed_unknown_db() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let executor = ShamirAdminExecutor {
        shamir,
        db_name: "missing_db".into(),
        actor: Actor::System,
        repo_admin_observer: None,
        pinned: Default::default(),
        claim: Default::default(),
    };
    let op = ddl::create_repo("r1").build();
    let error = executor
        .execute_admin(&op)
        .await
        .expect_err("a missing parent database must refuse CREATE REPO");
    assert_eq!(error.code(), Some("unknown_db"), "{error:?}");
}

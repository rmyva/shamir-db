use std::time::Duration;

use crate::shamir_db::dict_scope::field_scope;

use crate::engine::query::batch::BatchError;
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::storage::storage_membuffer::MemBufferConfig;
use crate::ShamirDb;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::read::receipts::{
    BufferConfigOpKind, BufferConfigReceipt, FunctionValidatorReceiptDto, ListValidatorsReceipt,
    TypedReplyDto,
};
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};

const DB: &str = "testdb";
const REPO: &str = "main";
const TABLE: &str = "items";
const OWNER: u64 = 7;
const READER: u64 = 8;

async fn setup() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), db.create_db(DB))
        .await
        .unwrap()
        .unwrap();
    let config =
        RepoConfig::new(REPO, BoxRepoFactory::in_memory()).add_table(TableConfig::new(TABLE));
    tokio::time::timeout(Duration::from_secs(10), db.add_repo(DB, config))
        .await
        .unwrap()
        .unwrap();
    for path in [ResourcePath::database(DB), ResourcePath::store(DB, REPO)] {
        tokio::time::timeout(
            Duration::from_secs(10),
            db.set_resource_meta(&path, &ResourceMeta::open()),
        )
        .await
        .unwrap()
        .unwrap();
    }
    db
}

async fn table_acl(db: &ShamirDb, table: &str) {
    db.set_resource_meta(
        &ResourcePath::table(DB, REPO, table),
        &ResourceMeta {
            owner: Actor::User(OWNER),
            group: None,
            mode: 0o700,
        },
    )
    .await
    .unwrap();
}

fn request(
    op: impl shamir_query_builder::batch::IntoBatchOp,
) -> shamir_query_types::batch::BatchRequest {
    let mut batch = Batch::new();
    batch.id(0);
    batch.op("read", op);
    batch.build()
}

async fn attempted(
    db: &ShamirDb,
    actor: Actor,
    req: &shamir_query_types::batch::BatchRequest,
) -> (Option<String>, String) {
    let err = tokio::time::timeout(Duration::from_secs(10), db.execute_as(actor, DB, req))
        .await
        .unwrap()
        .unwrap_err();
    match err {
        BatchError::QueryError { code, message, .. } => (code, message),
        other => panic!("expected QueryError, got {other:?}"),
    }
}

fn index_req(table: &str) -> shamir_query_types::batch::BatchRequest {
    request(ddl::list_indexes(table).repo(REPO))
}
fn buffer_req(table: &str) -> shamir_query_types::batch::BatchRequest {
    request(ddl::get_buffer_config(table).repo(REPO))
}
fn validators_req(table: &str) -> shamir_query_types::batch::BatchRequest {
    request(ddl::list_validators(table).db(DB).repo(REPO))
}

fn minimal_validator_wasm_b64() -> String {
    STANDARD.encode(
        wat::parse_str(
            r#"(module
        (memory (export "memory") 2)
        (func (export "shamir_alloc") (param i32) (result i32) i32.const 1024)
        (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0)
    )"#,
        )
        .unwrap(),
    )
}

#[tokio::test]
/// Kills removal of list_indexes' authorize_access, its only per-table gate.
/// Guide 04-access.md: the read refusal for an unreadable table comes as
/// `unknown_table`, like a missing table, so the ACL is not an existence
/// oracle.
async fn list_indexes_acl_denial_masks_as_unknown_table() {
    let db = setup().await;
    table_acl(&db, TABLE).await;
    let (code, _) = attempted(&db, Actor::User(READER), &index_req(TABLE)).await;
    assert_eq!(
        code.as_deref(),
        Some("unknown_table"),
        "an unreadable table must read as unknown_table, not access_denied"
    );
}

#[tokio::test]
/// An unreadable (closed) table is not told from a missing one: same code
/// and same message (guide 04-access.md).
async fn list_indexes_unreadable_and_missing_are_indistinguishable() {
    let db = setup().await;
    table_acl(&db, TABLE).await;
    let unreadable = attempted(&db, Actor::User(READER), &index_req(TABLE)).await;
    let missing = attempted(&db, Actor::User(READER), &index_req("missing")).await;
    assert_eq!(
        unreadable.0.as_deref(),
        Some("unknown_table"),
        "an unreadable table must read as unknown_table, not access_denied"
    );
    assert_eq!(
        unreadable, missing,
        "closed and missing tables must share the refusal code and message"
    );
}

#[tokio::test]
async fn list_indexes_owner_sees_seeded_index() {
    let db = setup().await;
    let scope = field_scope(&db, DB, REPO, &["id"]).await;
    let mut seed = Batch::new();
    seed.id(0);
    seed.op(
        "create",
        ddl::create_index("oracle_idx", TABLE)
            .field("id")
            .repo(REPO)
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    seed.scopes([scope.scope.clone()]);
    let req = seed.try_build().unwrap();
    tokio::time::timeout(Duration::from_secs(10), db.execute(DB, &req))
        .await
        .unwrap()
        .unwrap();
    table_acl(&db, TABLE).await;
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        db.execute_as(Actor::User(OWNER), DB, &index_req(TABLE)),
    )
    .await
    .unwrap()
    .unwrap();
    let record = &resp.results[&shamir_query_types::read::OpSlot(0)].records[0];
    let shamir_query_types::read::QueryRecord::TypedReply(dto) = record else {
        panic!("list_indexes must be a typed reply row, got {record:?}")
    };
    let shamir_query_types::read::TypedReplyDto::ListIndexes(receipt) = &**dto else {
        panic!("the typed reply is the list-indexes receipt, got {dto:?}")
    };
    assert_eq!(receipt.target, 3);
    assert_eq!(receipt.indexes.len(), 1);
    assert_eq!(receipt.indexes[0].name, "oracle_idx");
    assert!(!receipt.indexes[0].unique);
}

#[tokio::test]
/// Kills removal of get_buffer_config's authorize_access, its only per-table gate.
async fn get_buffer_config_acl_denial_kills_missing_read_authorize() {
    let db = setup().await;
    table_acl(&db, TABLE).await;
    assert_eq!(
        attempted(&db, Actor::User(READER), &buffer_req(TABLE))
            .await
            .0
            .as_deref(),
        Some("access_denied")
    );
}

#[tokio::test]
/// The guide's unreadable≈missing rule is NOT implemented on these admin endpoints today.
async fn get_buffer_config_unreadable_existing_and_missing_are_distinguishable() {
    let db = setup().await;
    table_acl(&db, TABLE).await;
    assert_eq!(
        attempted(&db, Actor::User(READER), &buffer_req(TABLE))
            .await
            .0
            .as_deref(),
        Some("access_denied")
    );
    assert_eq!(
        attempted(&db, Actor::User(READER), &buffer_req("missing"))
            .await
            .0,
        None
    );
}

#[tokio::test]
async fn get_buffer_config_owner_sees_seeded_config() {
    let db = setup().await;
    let cfg = shamir_query_types::admin::BufferConfigDto {
        max_bytes: 123456,
        max_entries: 321,
        ttl_ms: Some(987),
        flush_interval_ms: 456,
        flush_batch_size: 23,
    };
    // Seeded through the engine: the DDL op refuses a table with no write
    // buffer, and this test is about the read.
    let table = db.get_table(DB, REPO, TABLE).await.unwrap();
    table
        .set_buffer_config(&MemBufferConfig {
            max_bytes: cfg.max_bytes,
            max_entries: cfg.max_entries,
            ttl_ms: cfg.ttl_ms,
            flush_interval_ms: cfg.flush_interval_ms,
            flush_batch_size: cfg.flush_batch_size,
        })
        .await
        .unwrap();
    table_acl(&db, TABLE).await;
    // The authorized owner now reads the typed id-20 receipt built from the
    // post-mutation in-memory state (no map refusal any more).
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        db.execute_as(Actor::User(OWNER), DB, &buffer_req(TABLE)),
    )
    .await
    .expect("the owner read must finish in time")
    .unwrap_or_else(|e| panic!("the owner must read the typed receipt, got {e}"));
    let shamir_query_types::read::QueryRecord::TypedReply(dto) =
        &resp.results[&shamir_query_types::read::OpSlot(0)].records[0]
    else {
        panic!(
            "the owner gets a typed reply record, got {:?}",
            resp.results[&shamir_query_types::read::OpSlot(0)].records[0]
        )
    };
    let TypedReplyDto::BufferConfig(BufferConfigReceipt {
        config,
        op_kind,
        table,
        repo,
    }) = &**dto
    else {
        panic!("the reply is the typed id-20 buffer-config receipt, got {dto:?}")
    };
    assert_eq!(*op_kind, BufferConfigOpKind::Get);
    assert_eq!(table, TABLE);
    assert_eq!(repo, REPO);
    assert_eq!(
        config.as_ref().and_then(|c| c.as_ref()),
        Some(&cfg),
        "the seeded config round-trips verbatim"
    );
}

#[tokio::test]
/// Kills removal of list_validators' authorize_access, its only per-table gate.
async fn list_validators_acl_denial_kills_missing_read_authorize() {
    let db = setup().await;
    table_acl(&db, TABLE).await;
    assert_eq!(
        attempted(&db, Actor::User(READER), &validators_req(TABLE))
            .await
            .0
            .as_deref(),
        Some("access_denied")
    );
}

#[tokio::test]
/// The guide's unreadable≈missing rule is NOT implemented on these admin endpoints today.
async fn list_validators_unreadable_existing_and_missing_are_distinguishable() {
    let db = setup().await;
    table_acl(&db, TABLE).await;
    assert_eq!(
        attempted(&db, Actor::User(READER), &validators_req(TABLE))
            .await
            .0
            .as_deref(),
        Some("access_denied")
    );
    assert_eq!(
        attempted(&db, Actor::User(READER), &validators_req("missing"))
            .await
            .0,
        None
    );
}

#[tokio::test]
async fn list_validators_owner_sees_seeded_binding() {
    let db = setup().await;
    let create = ddl::create_validator("oracle_validator")
        .wasm(minimal_validator_wasm_b64())
        .build()
        .unwrap();
    let bind = ddl::bind_validator("oracle_validator", TABLE)
        .db(DB)
        .repo(REPO)
        .ops([shamir_query_types::WriteOp::Insert])
        .build();
    let mut seed = Batch::new();
    seed.id(0);
    seed.op("create", create);
    seed.op("bind", bind);
    let req = seed.try_build().unwrap();
    tokio::time::timeout(Duration::from_secs(10), db.execute(DB, &req))
        .await
        .unwrap()
        .unwrap();
    table_acl(&db, TABLE).await;
    // The authorized owner now reads the typed id-17 receipt carrying the
    // bound validator (no map refusal any more).
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        db.execute_as(Actor::User(OWNER), DB, &validators_req(TABLE)),
    )
    .await
    .expect("the owner read must finish in time")
    .unwrap_or_else(|e| panic!("the owner must read the typed receipt, got {e}"));
    let shamir_query_types::read::QueryRecord::TypedReply(dto) =
        &resp.results[&shamir_query_types::read::OpSlot(0)].records[0]
    else {
        panic!(
            "the owner gets a typed reply record, got {:?}",
            resp.results[&shamir_query_types::read::OpSlot(0)].records[0]
        )
    };
    let TypedReplyDto::FunctionValidatorReceipt(FunctionValidatorReceiptDto::ListValidators(
        ListValidatorsReceipt { validators, table },
    )) = &**dto
    else {
        panic!("the reply is the typed id-17 list-validators receipt, got {dto:?}")
    };
    assert_eq!(table, TABLE);
    assert_eq!(validators.len(), 1, "the seeded binding is listed");
    let expected_id = db
        .validator_id("oracle_validator")
        .expect("seeded validator must be registered")
        .to_string();
    assert_eq!(validators[0].validator_id, expected_id);
}

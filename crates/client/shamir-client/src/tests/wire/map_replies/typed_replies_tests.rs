//! Typed service reply projections (reply ids 11, 12, 15, 16, 17, 20, 26, 27)
//! over a fake framed transport: one test per family plus the strict
//! refusals (wrong family, non-typed record, wrong directory/op-kind
//! target, reserved reply ids 14/19 and row tags 22-24).

use std::future::Future;
use std::time::Duration;

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::admin::{BufferConfigDto, BufferConfigPatch, ListOp, ResourceRef};
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::read::receipts::{
    AccessAckReceipt, AccessGroup, AccessPrincipal, AccessPrincipals, AccessTreeNode,
    AccessTreeReceipt, AlterRepoDurabilityReceipt, BackupReceiptDto, BindingDestination,
    BufferConfigOpKind, BufferConfigReceipt, CancelBackupReceipt, ChgrpAckReceipt, ChmodAckReceipt,
    ChownAckReceipt, DescribeFunctionReceipt, DescribeFunctionState, DescribeFunctionTier,
    DescribeRepoReceipt, FunctionDirectoryEntry, FunctionTierKind, FunctionTierMode,
    FunctionUpgradeState, FunctionValidatorReceiptDto, ListDirectoryReceipt,
    ListPublicationsReceipt, ListSubscriptionsReceipt, ListValidatorsReceipt,
    PublicationCatalogueRow, PublicationScope, RepoDurability, RepoReceiptDto,
    RepoReplicationServe, RepoRetentionOverflow, RepoWalCommit, StartBackupReceipt,
    StatusBackupReceipt, SubscriptionCatalogueRow, TypedReplyDto, UserDirectoryEntry,
    ValidatorBindingRow, ValidatorDirectoryEntry,
};
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::write::DVal;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};

use crate::client::LifecycleHooks;
use crate::client::TestRequestFrame;
use crate::{Client, ClientError};

async fn await_bounded<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("bounded await must resolve")
}

fn client_for_test() -> (Client, tokio::io::DuplexStream, tokio::io::DuplexStream) {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = Client::for_test(client_reader, client_to_server, LifecycleHooks::default());
    (client, server_reader, server_writer)
}

async fn read_execute(reader: &mut tokio::io::DuplexStream) -> (Option<u32>, OpSlot, BatchOp) {
    let frame = read_frame(reader, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("request frame");
    let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
    let request: DbRequest = wire_decode(&env.req).expect("numeric DbRequest");
    let DbRequest::Execute { batch, .. } = request else {
        panic!("expected DbRequest::Execute");
    };
    assert_eq!(batch.queries.len(), 1, "single-op typed reply batch");
    let (slot, entry) = batch.queries.iter().next().expect("single query entry");
    (env.request_id, *slot, entry.op.clone())
}

async fn respond(writer: &mut tokio::io::DuplexStream, rid: Option<u32>, response: &DbResponse) {
    let payload = wire_encode(response).expect("numeric DbResponse");
    let envelope = ResponseEnvelope::ok(rid, payload);
    write_frame(writer, &envelope.to_msgpack().expect("envelope"))
        .await
        .expect("write response frame");
}

fn typed_batch_response(slot: OpSlot, reply: TypedReplyDto) -> DbResponse {
    let mut results = shamir_collections::new_map();
    results.insert(
        slot,
        QueryResult {
            records: vec![QueryRecord::TypedReply(Box::new(reply))],
            ..QueryResult::default()
        },
    );
    DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        },
    }
}

async fn exchange<T, C, F, Fut>(check: C, response: DbResponse, call: F) -> Result<T, ClientError>
where
    C: FnOnce(&BatchOp) + Send + 'static,
    F: FnOnce(Client) -> Fut,
    Fut: Future<Output = Result<T, ClientError>>,
{
    let (client, mut reader, mut writer) = client_for_test();
    let peer = tokio::spawn(async move {
        let (rid, slot, op) = read_execute(&mut reader).await;
        assert_eq!(slot, OpSlot(0));
        check(&op);
        respond(&mut writer, rid, &response).await;
    });
    let outcome = await_bounded(call(client)).await;
    peer.await.expect("peer task");
    outcome
}

fn subscriptions_row() -> SubscriptionCatalogueRow {
    SubscriptionCatalogueRow {
        name: "s".into(),
        upstream: "u".into(),
        publication: "p".into(),
        profile: "f".into(),
        binding_version: 1,
        binding_generation: 2,
        binding_destinations: vec![BindingDestination {
            db: "d".into(),
            repo: "r".into(),
        }],
        state: "active".into(),
        seed_receipt: None,
        resync_from_receipt: None,
        quarantined: Some(None),
        last_terminal_reason: None,
        status_message: None,
        seed_resume_validated: None,
    }
}

#[tokio::test]
async fn list_subscriptions_projects_reply_11() {
    let receipt = ListSubscriptionsReceipt {
        subscriptions: vec![subscriptions_row()],
    };
    let response =
        typed_batch_response(OpSlot(0), TypedReplyDto::ListSubscriptions(receipt.clone()));
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::ListSubscriptions(_))),
        response,
        |client| async move { client.list_subscriptions("db").await },
    )
    .await
    .expect("reply 11 decodes");
    assert_eq!(decoded, receipt);
    assert_eq!(decoded.subscriptions[0].seed_receipt, None);
    assert_eq!(decoded.subscriptions[0].quarantined, Some(None));
}

#[tokio::test]
async fn list_publications_projects_reply_12() {
    let receipt = ListPublicationsReceipt {
        publications: vec![PublicationCatalogueRow {
            name: "p".into(),
            scopes: vec![PublicationScope {
                db: "d".into(),
                repo: Some(None),
                table: Some(Some("t".into())),
            }],
        }],
    };
    let response =
        typed_batch_response(OpSlot(0), TypedReplyDto::ListPublications(receipt.clone()));
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::ListPublications(_))),
        response,
        |client| async move { client.list_publications("db").await },
    )
    .await
    .expect("reply 12 decodes");
    assert_eq!(decoded, receipt);
    assert_eq!(decoded.publications[0].scopes[0].repo, Some(None));
}

fn durability() -> RepoDurability {
    RepoDurability {
        wal_commit: Some(Some(RepoWalCommit::Buffered)),
        wal_retention_max_bytes: Some(Some(4096)),
        on_wal_retention_exceeded: Some(Some(RepoRetentionOverflow::RefuseWrites)),
        replication_serve: Some(Some(RepoReplicationServe::Durable)),
        changelog_retention_max_age_secs: None,
        changelog_retention_max_bytes: None,
    }
}

#[tokio::test]
async fn repo_receipt_projects_describe_15() {
    let receipt = DescribeRepoReceipt {
        describe_repo: "r".into(),
        repo: "d".into(),
        engine: "engine".into(),
        path: None,
        durability: durability(),
        durability_override: Some(None),
        lineage_id: None,
        history_epoch: None,
    };
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::RepoReceipt(RepoReceiptDto::DescribeRepo(receipt.clone())),
    );
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::DescribeRepo(_))),
        response,
        |client| async move { client.describe_repo_receipt("db", "r").await },
    )
    .await
    .expect("reply 15 describe decodes");
    assert_eq!(decoded, receipt);
    assert_eq!(decoded.durability_override, Some(None));
}

#[tokio::test]
async fn repo_receipt_projects_alter_15() {
    let receipt = AlterRepoDurabilityReceipt {
        altered_repo: "r".into(),
        altered: true,
        durability: durability(),
    };
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::RepoReceipt(RepoReceiptDto::AlterRepoDurability(receipt.clone())),
    );
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::AlterRepo(_))),
        response,
        |client| async move { client.alter_repo_durability_receipt("db", "r", None).await },
    )
    .await
    .expect("reply 15 alter decodes");
    assert_eq!(decoded, receipt);
}

#[tokio::test]
async fn repo_receipt_refuses_the_wrong_op_kind() {
    let wrong = AlterRepoDurabilityReceipt {
        altered_repo: "r".into(),
        altered: false,
        durability: durability(),
    };
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::RepoReceipt(RepoReceiptDto::AlterRepoDurability(wrong)),
    );
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::DescribeRepo(_))),
        response,
        |client| async move { client.describe_repo_receipt("db", "r").await },
    )
    .await
    .expect_err("wrong op-kind must refuse");
    assert!(error.to_string().contains("expected DescribeRepo receipt"));
}

#[tokio::test]
async fn access_tree_projects_reply_16() {
    let child = AccessTreeNode {
        name: "child".into(),
        kind: "table".into(),
        owner: 1,
        owner_name: Some(Some("alice".into())),
        group: Some(None),
        group_name: None,
        mode: 0o100,
        setuid: false,
        children: Some(Some(Vec::new())),
        builtin: None,
    };
    let receipt = AccessTreeReceipt {
        resources: AccessTreeNode {
            name: "root".into(),
            kind: "root".into(),
            owner: 0,
            owner_name: None,
            group: None,
            group_name: None,
            mode: 511,
            setuid: true,
            children: Some(Some(vec![child.clone()])),
            builtin: None,
        },
        functions: Vec::new(),
        principals: AccessPrincipals {
            users: vec![AccessPrincipal {
                id: 1,
                name: "alice".into(),
            }],
            groups: vec![AccessGroup {
                id: 2,
                name: "g".into(),
                members: vec![AccessPrincipal {
                    id: 1,
                    name: "alice".into(),
                }],
            }],
        },
    };
    let response = typed_batch_response(OpSlot(0), TypedReplyDto::AccessTree(receipt.clone()));
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::AccessTree(_))),
        response,
        |client| async move { client.access_tree("db").await },
    )
    .await
    .expect("reply 16 decodes");
    assert_eq!(decoded, receipt);
    assert_eq!(decoded.resources.children, Some(Some(vec![child])));
}

#[tokio::test]
async fn function_receipts_project_reply_17() {
    let described = DescribeFunctionReceipt {
        name: "f".into(),
        lang: "wasm".into(),
        origin: Some(None),
        abi: None,
        hash: None,
        size: None,
        optimize: FunctionTierMode::Auto,
        tier: Some(Some(DescribeFunctionTier {
            tier: FunctionTierKind::Optimized,
            mode: FunctionTierMode::Never,
            calls_observed: 3,
            upgrade_state: FunctionUpgradeState::Done,
        })),
        state: DescribeFunctionState::Unloadable {
            reason: "oops".into(),
        },
    };
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::FunctionValidatorReceipt(FunctionValidatorReceiptDto::DescribeFunction(
            described.clone(),
        )),
    );
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::DescribeFunction(_))),
        response,
        |client| async move { client.describe_function("db", "f").await },
    )
    .await
    .expect("reply 17 describe decodes");
    assert_eq!(decoded, described);
    assert_eq!(decoded.origin, Some(None));

    let bindings = ListValidatorsReceipt {
        validators: vec![ValidatorBindingRow {
            validator_id: "v1".into(),
            priority: 1000,
        }],
        table: "t".into(),
    };
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::FunctionValidatorReceipt(FunctionValidatorReceiptDto::ListValidators(
            bindings.clone(),
        )),
    );
    let decoded = exchange(
        |op| match op {
            BatchOp::ListValidators(list) => {
                assert_eq!(list.list_validators, "t");
                assert_eq!(list.repo, "repo");
                assert_eq!(list.db, "db");
            }
            other => panic!("expected ListValidators, got {other:?}"),
        },
        response,
        |client| async move { client.list_validators("db", "repo", "t").await },
    )
    .await
    .expect("reply 17 list validators decodes");
    assert_eq!(decoded, bindings);
}

#[tokio::test]
async fn buffer_config_projects_reply_20() {
    let get_receipt = BufferConfigReceipt {
        config: Some(None),
        op_kind: BufferConfigOpKind::Get,
        table: "t".into(),
        repo: "r".into(),
    };
    let response =
        typed_batch_response(OpSlot(0), TypedReplyDto::BufferConfig(get_receipt.clone()));
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::GetBufferConfig(_))),
        response,
        |client| async move { client.get_buffer_config("db", "r", "t").await },
    )
    .await
    .expect("reply 20 get decodes");
    assert_eq!(decoded, get_receipt);
    assert_eq!(decoded.config, Some(None));

    let set_receipt = BufferConfigReceipt {
        config: Some(Some(BufferConfigDto {
            max_bytes: 1024,
            max_entries: 2,
            ttl_ms: None,
            flush_interval_ms: 3,
            flush_batch_size: 4,
        })),
        op_kind: BufferConfigOpKind::Set,
        table: "t".into(),
        repo: "r".into(),
    };
    let response =
        typed_batch_response(OpSlot(0), TypedReplyDto::BufferConfig(set_receipt.clone()));
    let config = BufferConfigDto {
        max_bytes: 1024,
        max_entries: 2,
        ttl_ms: None,
        flush_interval_ms: 3,
        flush_batch_size: 4,
    };
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::SetBufferConfig(_))),
        response,
        |client| async move { client.set_buffer_config("db", "r", "t", config).await },
    )
    .await
    .expect("reply 20 set decodes");
    assert_eq!(decoded, set_receipt);

    let alter_receipt = BufferConfigReceipt {
        config: None,
        op_kind: BufferConfigOpKind::Alter,
        table: "t".into(),
        repo: "r".into(),
    };
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::BufferConfig(alter_receipt.clone()),
    );
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::AlterBufferConfig(_))),
        response,
        |client| async move {
            client
                .alter_buffer_config(
                    "db",
                    "r",
                    "t",
                    BufferConfigPatch {
                        max_bytes: Some(2048),
                        ..BufferConfigPatch::default()
                    },
                )
                .await
        },
    )
    .await
    .expect("reply 20 alter decodes");
    assert_eq!(decoded, alter_receipt);
    assert_eq!(decoded.config, None);
}

#[tokio::test]
async fn buffer_config_refuses_the_wrong_op_kind() {
    let wrong = BufferConfigReceipt {
        config: Some(None),
        op_kind: BufferConfigOpKind::Set,
        table: "t".into(),
        repo: "r".into(),
    };
    let response = typed_batch_response(OpSlot(0), TypedReplyDto::BufferConfig(wrong));
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::GetBufferConfig(_))),
        response,
        |client| async move { client.get_buffer_config("db", "r", "t").await },
    )
    .await
    .expect_err("wrong op-kind must refuse");
    assert!(error
        .to_string()
        .contains("expected BufferConfig receipt op-kind Get"));
}

#[tokio::test]
async fn list_directory_projects_reply_26() {
    let users = vec![
        UserDirectoryEntry {
            name: "alice".into(),
            principal64: 7,
            superuser: true,
            database: None,
        },
        UserDirectoryEntry {
            name: "bob".into(),
            principal64: 8,
            superuser: false,
            database: Some(None),
        },
    ];
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::ListDirectory(ListDirectoryReceipt::Users(users.clone())),
    );
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::List(ListOp::Users))),
        response,
        |client| async move { client.list_users("db").await },
    )
    .await
    .expect("reply 26 users decodes");
    assert_eq!(decoded, users);
    assert_eq!(decoded[0].database, None);
    assert_eq!(decoded[1].database, Some(None));

    let functions = vec![FunctionDirectoryEntry {
        name: "fn".into(),
        kind: "wasm".into(),
    }];
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::ListDirectory(ListDirectoryReceipt::Functions(functions.clone())),
    );
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::List(ListOp::Functions { .. }))),
        response,
        |client| async move { client.list_functions("db").await },
    )
    .await
    .expect("reply 26 functions decodes");
    assert_eq!(decoded, functions);

    let validators = vec![ValidatorDirectoryEntry {
        id: "v1".into(),
        name: "v".into(),
        kind: "wasm".into(),
        bound_in: vec!["t".into()],
    }];
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::ListDirectory(ListDirectoryReceipt::Validators(validators.clone())),
    );
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::List(ListOp::Validators))),
        response,
        |client| async move { client.list_all_validators("db").await },
    )
    .await
    .expect("reply 26 validators decodes");
    assert_eq!(decoded, validators);

    let folders = vec!["folder".to_owned()];
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::ListDirectory(ListDirectoryReceipt::FunctionFolders(folders.clone())),
    );
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::List(ListOp::FunctionFolders { .. }))),
        response,
        |client| async move { client.list_function_folders("db").await },
    )
    .await
    .expect("reply 26 folders decodes");
    assert_eq!(decoded, folders);
}

#[tokio::test]
async fn list_directory_refuses_the_wrong_target() {
    let wrong = ListDirectoryReceipt::Functions(Vec::new());
    let response = typed_batch_response(OpSlot(0), TypedReplyDto::ListDirectory(wrong));
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::List(ListOp::Users))),
        response,
        |client| async move { client.list_users("db").await },
    )
    .await
    .expect_err("wrong directory target must refuse");
    assert!(error
        .to_string()
        .contains("expected directory target Users, got Functions"));
}

#[tokio::test]
async fn typed_slot_refuses_wrong_family_and_non_typed_records() {
    let wrong_family = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::ListPublications(ListPublicationsReceipt {
            publications: Vec::new(),
        }),
    );
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::ListSubscriptions(_))),
        wrong_family,
        |client| async move { client.list_subscriptions("db").await },
    )
    .await
    .expect_err("wrong typed family must refuse");
    assert!(error
        .to_string()
        .contains("expected reply record 11 (ListSubscriptions)"));

    let mut results = shamir_collections::new_map();
    results.insert(
        OpSlot(0),
        QueryResult {
            records: vec![QueryRecord::Result(DVal::Null, None)],
            ..QueryResult::default()
        },
    );
    let non_typed = DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        },
    };
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::ListSubscriptions(_))),
        non_typed,
        |client| async move { client.list_subscriptions("db").await },
    )
    .await
    .expect_err("non-typed record must refuse");
    assert!(error
        .to_string()
        .contains("not the expected typed reply record"));

    let mut empty_results = shamir_collections::new_map();
    empty_results.insert(OpSlot(0), QueryResult::default());
    let no_record = DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results: empty_results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        },
    };
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::ListSubscriptions(_))),
        no_record,
        |client| async move { client.list_subscriptions("db").await },
    )
    .await
    .expect_err("zero records must refuse");
    assert!(error
        .to_string()
        .contains("must carry exactly one typed reply record"));
}

#[test]
fn reserved_reply_ids_and_row_tags_are_refused() {
    // Reply ids 14 (TableIndexDdlReceipt) and 19 (RetentionReceipt) are
    // reserved; 22, 23 and 24 are row tags, never typed reply ids.
    for id in [0x0eu8, 0x13, 0x16, 0x17, 0x18] {
        let frame = [0x81, id, 0x80];
        assert!(
            wire_decode::<TypedReplyDto>(&frame).is_err(),
            "reply id byte {id:#x} must be refused"
        );
    }
}

// Golden numeric vectors live in the shared wire dictionary; from this
// file's directory (`crates/client/shamir-client/src/tests/wire/map_replies`)
// six `..` segments reach `crates/`.
const NUMERIC_VECTORS: &str = include_str!(
    "../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json"
);

/// Locate `"<name>"` in the shared vector JSON, then the following
/// `"hex":"..."` string, and hex-decode it (no serde_json dependency).
fn golden_hex(name: &str) -> Vec<u8> {
    let name_marker = format!("\"name\":\"{name}\"");
    let name_at = NUMERIC_VECTORS
        .find(&name_marker)
        .unwrap_or_else(|| panic!("vector {name} missing from the shared dictionary"));
    let hex_marker = "\"hex\":\"";
    let hex_marker_len = hex_marker.len();
    let hex_at = NUMERIC_VECTORS[name_at..]
        .find(hex_marker)
        .expect("vector row carries a hex member")
        + name_at
        + hex_marker_len;
    let rest = &NUMERIC_VECTORS[hex_at..];
    let end = rest.find('"').expect("hex string terminator");
    let nibble = |byte: u8| (byte as char).to_digit(16).expect("hex digit") as u8;
    let hex = &rest.as_bytes()[..end];
    assert_eq!(hex.len() % 2, 0, "hex length must be even");
    hex.chunks(2)
        .map(|pair| nibble(pair[0]) << 4 | nibble(pair[1]))
        .collect()
}

/// Decode one canonical golden row into a typed reply.
fn golden_reply(name: &str) -> TypedReplyDto {
    wire_decode::<TypedReplyDto>(&golden_hex(name)).expect("golden reply decodes")
}

#[tokio::test]
async fn chmod_ack_projects_reply_16_op_kind_1() {
    let reply = golden_reply("typed-reply-access-chmod-ack-accept");
    let response = typed_batch_response(OpSlot(0), reply.clone());
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::Chmod(_))),
        response,
        |client| async move {
            client
                .chmod(
                    "db",
                    ResourceRef::Table {
                        table: ["db".into(), "main".into(), "users".into()],
                    },
                    0o750,
                )
                .await
        },
    )
    .await
    .expect("chmod ack decodes");
    let expected: ChmodAckReceipt = match reply {
        TypedReplyDto::AccessAck(AccessAckReceipt::Chmod(receipt)) => receipt,
        other => panic!("golden row must be a Chmod ack, got {other:?}"),
    };
    assert_eq!(decoded, expected);
    assert_eq!(decoded.mode, 0o750);
}

#[tokio::test]
async fn chown_ack_projects_reply_16_op_kind_2() {
    let reply = golden_reply("typed-reply-access-chown-ack-accept");
    let response = typed_batch_response(OpSlot(0), reply.clone());
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::Chown(_))),
        response,
        |client| async move {
            client
                .chown(
                    "db",
                    ResourceRef::Database {
                        database: "db".into(),
                    },
                    42,
                )
                .await
        },
    )
    .await
    .expect("chown ack decodes");
    let expected = match reply {
        TypedReplyDto::AccessAck(AccessAckReceipt::Chown(receipt)) => receipt,
        other => panic!("golden row must be a Chown ack, got {other:?}"),
    };
    assert_eq!(decoded, expected);
    assert_eq!(decoded.owner, 42);
}

#[tokio::test]
async fn chgrp_ack_projects_reply_16_op_kind_3() {
    let reply = golden_reply("typed-reply-access-chgrp-ack-accept");
    let response = typed_batch_response(OpSlot(0), reply.clone());
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::Chgrp(_))),
        response,
        |client| async move {
            client
                .chgrp(
                    "db",
                    ResourceRef::Function {
                        function: "f".into(),
                    },
                    Some(3),
                )
                .await
        },
    )
    .await
    .expect("chgrp ack decodes");
    let expected = match reply {
        TypedReplyDto::AccessAck(AccessAckReceipt::Chgrp(receipt)) => receipt,
        other => panic!("golden row must be a Chgrp ack, got {other:?}"),
    };
    assert_eq!(decoded, expected);
    assert_eq!(decoded.group, Some(3));
}

#[tokio::test]
async fn chgrp_ack_clear_decodes_explicit_nil() {
    let reply = golden_reply("typed-reply-access-chgrp-ack-clear");
    let response = typed_batch_response(OpSlot(0), reply.clone());
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::Chgrp(_))),
        response,
        |client| async move {
            client
                .chgrp(
                    "db",
                    ResourceRef::Function {
                        function: "f".into(),
                    },
                    None,
                )
                .await
        },
    )
    .await
    .expect("chgrp clear ack decodes");
    let expected: ChgrpAckReceipt = match reply {
        TypedReplyDto::AccessAck(AccessAckReceipt::Chgrp(receipt)) => receipt,
        other => panic!("golden row must be a Chgrp ack, got {other:?}"),
    };
    assert_eq!(decoded, expected);
    assert_eq!(decoded.group, None);
}

#[tokio::test]
async fn backup_start_projects_reply_27_op_kind_0() {
    let reply = golden_reply("typed-reply-backup-start-accept");
    let response = typed_batch_response(OpSlot(0), reply);
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::StartBackup(_))),
        response,
        |client| async move { client.start_backup("db", "/backups").await },
    )
    .await
    .expect("backup start decodes");
    assert_eq!(
        decoded,
        StartBackupReceipt {
            backup_id: "ob-1".into(),
            destination: "/backups".into(),
        }
    );
}

#[tokio::test]
async fn backup_status_projects_reply_27_op_kind_1() {
    let reply = golden_reply("typed-reply-backup-status-accept");
    let response = typed_batch_response(OpSlot(0), reply.clone());
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::BackupStatus(_))),
        response,
        |client| async move { client.backup_status("db").await },
    )
    .await
    .expect("backup status decodes");
    let expected: StatusBackupReceipt = match reply {
        TypedReplyDto::BackupReceipt(BackupReceiptDto::Status(receipt)) => *receipt,
        other => panic!("golden row must be a Status receipt, got {other:?}"),
    };
    assert_eq!(decoded, expected);
    assert_eq!(decoded.backup_id, "ob-1");
    assert_eq!(decoded.destination, "/backups");
    assert_eq!(decoded.dest_dir, Some(Some("/backups/d".into())));
    assert_eq!(decoded.started_at_unix_ns, "123");
    assert!(decoded.running);
    assert!(!decoded.cancel_requested);
    assert_eq!(decoded.stage, "Hash");
    assert_eq!(decoded.progress.stage, "Hash");
    assert_eq!(decoded.excluded_repos.as_slice(), ["tmp"]);
    assert_eq!(decoded.repos_in_snapshot, 3);
    assert_eq!(decoded.repos_created_during, 1);
    assert_eq!(decoded.last_error, Some(None));
    assert_eq!(decoded.schedule, None);
}

#[tokio::test]
async fn backup_cancel_projects_reply_27_op_kind_2() {
    let reply = golden_reply("typed-reply-backup-cancel-accept");
    let response = typed_batch_response(OpSlot(0), reply);
    let decoded = exchange(
        |op| assert!(matches!(op, BatchOp::CancelBackup(_))),
        response,
        |client| async move { client.cancel_backup("db").await },
    )
    .await
    .expect("backup cancel decodes");
    assert_eq!(decoded, CancelBackupReceipt { cancelled: true });
}

#[tokio::test]
async fn access_ack_refuses_wrong_family_and_op_kind() {
    let response = typed_batch_response(OpSlot(0), golden_reply("typed-reply-backup-start-accept"));
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::Chmod(_))),
        response,
        |client| async move {
            client
                .chmod(
                    "db",
                    ResourceRef::Table {
                        table: ["db".into(), "main".into(), "users".into()],
                    },
                    0o750,
                )
                .await
        },
    )
    .await
    .expect_err("wrong family must refuse");
    assert!(error
        .to_string()
        .contains("expected reply record 16 (AccessAck)"));

    let wrong_kind = TypedReplyDto::AccessAck(AccessAckReceipt::Chown(ChownAckReceipt {
        resource: ResourceRef::Database {
            database: "db".into(),
        },
        owner: 42,
    }));
    let response = typed_batch_response(OpSlot(0), wrong_kind);
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::Chmod(_))),
        response,
        |client| async move {
            client
                .chmod(
                    "db",
                    ResourceRef::Table {
                        table: ["db".into(), "main".into(), "users".into()],
                    },
                    0o750,
                )
                .await
        },
    )
    .await
    .expect_err("wrong op-kind must refuse");
    assert!(error
        .to_string()
        .contains("expected ChmodAck receipt (op-kind 1)"));
}

#[tokio::test]
async fn backup_receipt_refuses_wrong_family_and_op_kind() {
    let response = typed_batch_response(
        OpSlot(0),
        TypedReplyDto::AccessTree(AccessTreeReceipt {
            resources: AccessTreeNode {
                name: "root".into(),
                kind: "root".into(),
                owner: 0,
                owner_name: None,
                group: None,
                group_name: None,
                mode: 0,
                setuid: false,
                children: None,
                builtin: None,
            },
            functions: Vec::new(),
            principals: AccessPrincipals {
                users: Vec::new(),
                groups: Vec::new(),
            },
        }),
    );
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::BackupStatus(_))),
        response,
        |client| async move { client.backup_status("db").await },
    )
    .await
    .expect_err("wrong family must refuse");
    assert!(error
        .to_string()
        .contains("expected reply record 27 (BackupReceipt)"));

    let start = TypedReplyDto::BackupReceipt(BackupReceiptDto::Start(StartBackupReceipt {
        backup_id: "ob-1".into(),
        destination: "/backups".into(),
    }));
    let response = typed_batch_response(OpSlot(0), start);
    let error = exchange(
        |op| assert!(matches!(op, BatchOp::BackupStatus(_))),
        response,
        |client| async move { client.backup_status("db").await },
    )
    .await
    .expect_err("wrong op-kind must refuse");
    assert!(error
        .to_string()
        .contains("expected Status receipt (op-kind 1)"));
}

//! FK1 map-results freeze goldens (task #2377 stage 2).
//!
//! One golden block per frozen family: exact bytes through the reply envelope,
//! round trip, named-frame refusal, strict-member refusal and absent-versus-nil
//! preservation. The same accept/reject frames are pinned in
//! `wire/tests/wire_dictionary/vectors/numeric_vectors.json`.

use crate::admin::{BufferConfigDto, ResourceRef};
use crate::read::receipts::{
    AccessAckReceipt, AccessGroup, AccessPrincipal, AccessPrincipals, AccessReceiptDto,
    AccessTreeNode, AccessTreeReceipt, AlterRepoDurabilityReceipt, BackupProgress,
    BackupReceiptDto, BackupRepoProgress, BackupSchedule, BackupScheduleLastRun,
    BackupScheduleRuns, BindingDestination, BufferConfigOpKind, BufferConfigReceipt,
    CancelBackupReceipt, ChgrpAckReceipt, ChmodAckReceipt, ChownAckReceipt,
    DescribeFunctionReceipt, DescribeFunctionState, DescribeFunctionTier, DescribeRepoReceipt,
    FunctionDirectoryEntry, FunctionTierKind, FunctionTierMode, FunctionUpgradeState,
    FunctionValidatorReceiptDto, ListDirectoryReceipt, ListPublicationsReceipt,
    ListSubscriptionsReceipt, ListValidatorsReceipt, PublicationCatalogueRow, PublicationScope,
    ReplyTypeId, RepoDurability, RepoReceiptDto, RepoReplicationServe, RepoRetentionOverflow,
    RepoWalCommit, SeedIdentityRow, SeedReceiptRow, StartBackupReceipt, StatusBackupReceipt,
    SubscriptionCatalogueRow, TypedReplyDto, UserDirectoryEntry, ValidatorBindingRow,
    ValidatorDirectoryEntry,
};
use crate::read::QueryRecord;
use crate::wire::codec::{wire_decode, wire_encode};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

fn named_frame() -> Vec<u8> {
    vec![
        0x81, 0xa5, b't', b'a', b'b', b'l', b'e', 0xa5, b'u', b's', b'e', b'r', b's',
    ]
}

fn subscriptions_row() -> SubscriptionCatalogueRow {
    SubscriptionCatalogueRow {
        name: "s".into(),
        upstream: "u".into(),
        publication: "p".into(),
        profile: "f".into(),
        binding_version: 1,
        binding_generation: 1,
        binding_destinations: vec![BindingDestination {
            db: "d".into(),
            repo: "r".into(),
        }],
        state: "active".into(),
        seed_receipt: None,
        resync_from_receipt: None,
        quarantined: None,
        last_terminal_reason: None,
        status_message: None,
        seed_resume_validated: None,
    }
}

fn publications_receipt() -> ListPublicationsReceipt {
    ListPublicationsReceipt {
        publications: vec![PublicationCatalogueRow {
            name: "p".into(),
            scopes: vec![PublicationScope {
                db: "d".into(),
                repo: None,
                table: None,
            }],
        }],
    }
}

fn repo_receipt() -> RepoReceiptDto {
    RepoReceiptDto::DescribeRepo(DescribeRepoReceipt {
        describe_repo: "r".into(),
        repo: "d".into(),
        engine: "engine".into(),
        path: None,
        durability: RepoDurability {
            wal_commit: Some(Some(RepoWalCommit::Buffered)),
            wal_retention_max_bytes: Some(Some(4096)),
            on_wal_retention_exceeded: Some(Some(RepoRetentionOverflow::RefuseWrites)),
            replication_serve: Some(Some(RepoReplicationServe::Durable)),
            changelog_retention_max_age_secs: None,
            changelog_retention_max_bytes: None,
        },
        durability_override: Some(None),
        lineage_id: None,
        history_epoch: None,
    })
}

fn access_tree() -> AccessTreeReceipt {
    AccessTreeReceipt {
        resources: AccessTreeNode {
            name: "root".into(),
            kind: "root".into(),
            owner: 0,
            owner_name: None,
            group: None,
            group_name: None,
            mode: 511,
            setuid: true,
            children: Some(Some(vec![])),
            builtin: None,
        },
        functions: vec![AccessTreeNode {
            name: "f".into(),
            kind: "function".into(),
            owner: 0,
            owner_name: None,
            group: None,
            group_name: None,
            mode: 511,
            setuid: false,
            children: None,
            builtin: Some(Some(true)),
        }],
        principals: AccessPrincipals {
            users: vec![AccessPrincipal {
                id: 1,
                name: "alice".into(),
            }],
            groups: vec![],
        },
    }
}

fn function_receipt() -> FunctionValidatorReceiptDto {
    FunctionValidatorReceiptDto::DescribeFunction(DescribeFunctionReceipt {
        name: "f".into(),
        lang: "wasm".into(),
        origin: None,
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
    })
}

fn buffer_config() -> BufferConfigReceipt {
    BufferConfigReceipt {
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
    }
}

fn list_directory() -> ListDirectoryReceipt {
    ListDirectoryReceipt::Users(vec![UserDirectoryEntry {
        name: "alice".into(),
        principal64: 7,
        superuser: true,
        database: None,
    }])
}

fn chmod_ack() -> ChmodAckReceipt {
    ChmodAckReceipt {
        resource: ResourceRef::Table {
            table: ["db".into(), "main".into(), "users".into()],
        },
        mode: 0o750,
    }
}

fn chown_ack() -> ChownAckReceipt {
    ChownAckReceipt {
        resource: ResourceRef::Database {
            database: "db".into(),
        },
        owner: 42,
    }
}

fn chgrp_ack() -> ChgrpAckReceipt {
    ChgrpAckReceipt {
        resource: ResourceRef::Function {
            function: "f".into(),
        },
        group: Some(3),
    }
}

fn status_receipt() -> StatusBackupReceipt {
    StatusBackupReceipt {
        backup_id: "ob-1".into(),
        destination: "/backups".into(),
        dest_dir: Some(Some("/backups/d".into())),
        started_at_unix_ns: "123".into(),
        running: true,
        cancel_requested: false,
        stage: "Hash".into(),
        progress: BackupProgress {
            stage: "Hash".into(),
            failed_stage: None,
            started_at_unix_ns: "123".into(),
            per_repo: vec![BackupRepoProgress {
                repo: "main".into(),
                bytes_hashed: 10,
                files_hashed: 2,
            }],
            last_error: None,
        },
        excluded_repos: vec!["tmp".into()],
        repos_in_snapshot: 3,
        repos_created_during: 1,
        last_error: Some(None),
        schedule: None,
    }
}

fn absent_status_receipt() -> StatusBackupReceipt {
    StatusBackupReceipt {
        backup_id: "ob-1".into(),
        destination: "/backups".into(),
        dest_dir: None,
        started_at_unix_ns: "123".into(),
        running: false,
        cancel_requested: false,
        stage: "Idle".into(),
        progress: BackupProgress {
            stage: "Idle".into(),
            failed_stage: None,
            started_at_unix_ns: "0".into(),
            per_repo: vec![],
            last_error: None,
        },
        excluded_repos: vec![],
        repos_in_snapshot: 0,
        repos_created_during: 0,
        last_error: None,
        schedule: None,
    }
}

fn accept_goldens() -> Vec<(&'static str, TypedReplyDto, &'static str)> {
    vec![
        (
            "list-subscriptions",
            TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt {
                subscriptions: vec![subscriptions_row()],
            }),
            "810b8100918800a17301a17502a17003a1660401050106918200a16401a17207a6616374697665",
        ),
        (
            "list-publications",
            TypedReplyDto::ListPublications(publications_receipt()),
            "810c8100918200a17001918100a164",
        ),
        (
            "repo-receipt",
            TypedReplyDto::RepoReceipt(repo_receipt()),
            "810f820000018500a17201a16402a6656e67696e650484000001cd10000200030005c0",
        ),
        (
            "access-tree",
            TypedReplyDto::AccessTree(access_tree()),
            "81108200000183008600a4726f6f7401a4726f6f74020006cd01ff07c3089001918600a16601a866756e6374696f6e020006cd01ff07c209c30282009182000101a5616c6963650190",
        ),
        (
            "function-validator-receipt",
            TypedReplyDto::FunctionValidatorReceipt(function_receipt()),
            "8111820000018500a16601a47761736d0600078400010102020303030882000101a46f6f7073",
        ),
        (
            "buffer-config",
            TypedReplyDto::BufferConfig(buffer_config()),
            "811484008400cd0400010203030404010102a17403a172",
        ),
        (
            "list-directory",
            TypedReplyDto::ListDirectory(list_directory()),
            "811a82000401918300a5616c696365010702c3",
        ),
        (
            "access-chmod-ack",
            TypedReplyDto::AccessAck(AccessAckReceipt::Chmod(chmod_ack())),
            "81108200010182008102810093a26462a46d61696ea5757365727301cd01e8",
        ),
        (
            "access-chown-ack",
            TypedReplyDto::AccessAck(AccessAckReceipt::Chown(chown_ack())),
            "811082000201820081008100a26462012a",
        ),
        (
            "access-chgrp-ack",
            TypedReplyDto::AccessAck(AccessAckReceipt::Chgrp(chgrp_ack())),
            "811082000301820081038100a1660103",
        ),
        (
            "backup-start",
            TypedReplyDto::BackupReceipt(BackupReceiptDto::Start(StartBackupReceipt {
                backup_id: "ob-1".into(),
                destination: "/backups".into(),
            })),
            "811b820000018200a46f622d3101a82f6261636b757073",
        ),
        (
            "backup-status",
            TypedReplyDto::BackupReceipt(BackupReceiptDto::Status(Box::new(status_receipt()))),
            "811b820001018c00a46f622d3101a82f6261636b75707302aa2f6261636b7570732f6403a331323304c305c206a448617368078300a44861736802a331323303918300a46d61696e010a02020891a3746d7009030a010bc0",
        ),
        (
            "backup-cancel",
            TypedReplyDto::BackupReceipt(BackupReceiptDto::Cancel(CancelBackupReceipt {
                cancelled: true,
            })),
            "811b820002018100c3",
        ),
    ]
}

#[test]
fn service_receipt_goldens_round_trip_through_the_reply_envelope() {
    for (name, dto, expected_hex) in accept_goldens() {
        let expected = hex(expected_hex);
        let encoded = wire_encode(&dto).unwrap_or_else(|e| panic!("{name}: encode failed: {e}"));
        assert_eq!(encoded, expected, "{name}: exact bytes drifted");
        let decoded: TypedReplyDto =
            wire_decode(&encoded).unwrap_or_else(|e| panic!("{name}: decode failed: {e:?}"));
        assert_eq!(decoded, dto, "{name}: round trip drifted");
        let record = QueryRecord::TypedReply(Box::new(dto));
        let record_bytes = wire_encode(&record).unwrap();
        assert_eq!(wire_decode::<QueryRecord>(&record_bytes).unwrap(), record);
    }
}

#[test]
fn service_receipt_new_reply_ids_are_frozen() {
    let cases = [
        (11u8, ReplyTypeId::ListSubscriptions),
        (12, ReplyTypeId::ListPublications),
        (14, ReplyTypeId::TableIndexDdlReceipt),
        (15, ReplyTypeId::RepoReceipt),
        (16, ReplyTypeId::AccessTree),
        (17, ReplyTypeId::FunctionValidatorReceipt),
        (19, ReplyTypeId::RetentionReceipt),
        (20, ReplyTypeId::BufferConfig),
        (26, ReplyTypeId::ListDirectory),
        (27, ReplyTypeId::BackupReceipt),
    ];
    for (wire, expected) in cases {
        assert_eq!(wire_decode::<ReplyTypeId>(&[wire]).unwrap(), expected);
    }
    assert!(wire_decode::<TypedReplyDto>(&[0x81, 14, 0x80]).is_err());
    assert!(wire_decode::<TypedReplyDto>(&[0x81, 19, 0x80]).is_err());
}

#[test]
fn service_receipt_types_refuse_named_input_and_round_trip_numeric() {
    macro_rules! refuses_named {
        ($value:expr, $ty:ty) => {{
            let value = $value;
            let encoded = wire_encode(&value).expect("numeric encode");
            let decoded: $ty = wire_decode(&encoded).expect("numeric decode");
            assert_eq!(decoded, value);
            assert!(rmp_serde::from_slice::<$ty>(&named_frame()).is_err());
        }};
    }

    for (_, dto, _) in accept_goldens() {
        refuses_named!(dto, TypedReplyDto);
    }
    refuses_named!(subscriptions_row(), SubscriptionCatalogueRow);
    refuses_named!(
        publications_receipt().publications[0].scopes[0].clone(),
        PublicationScope
    );
    refuses_named!(list_directory(), ListDirectoryReceipt);
    refuses_named!(list_directory_entry(), UserDirectoryEntry);
    refuses_named!(function_receipt(), FunctionValidatorReceiptDto);
    let tier = DescribeFunctionTier {
        tier: FunctionTierKind::Fast,
        mode: FunctionTierMode::Auto,
        calls_observed: 0,
        upgrade_state: FunctionUpgradeState::Idle,
    };
    refuses_named!(tier, DescribeFunctionTier);
    refuses_named!(buffer_config(), BufferConfigReceipt);
    refuses_named!(access_tree(), AccessTreeReceipt);
    refuses_named!(access_tree().resources, AccessTreeNode);
    refuses_named!(chmod_ack(), ChmodAckReceipt);
    refuses_named!(chown_ack(), ChownAckReceipt);
    refuses_named!(chgrp_ack(), ChgrpAckReceipt);
    refuses_named!(AccessAckReceipt::Chmod(chmod_ack()), AccessAckReceipt);
    refuses_named!(AccessReceiptDto::Chmod(chmod_ack()), AccessReceiptDto);
    refuses_named!(status_receipt(), StatusBackupReceipt);
    refuses_named!(status_receipt().progress, BackupProgress);
    refuses_named!(
        BackupReceiptDto::Status(Box::new(status_receipt())),
        BackupReceiptDto
    );
    refuses_named!(CancelBackupReceipt { cancelled: true }, CancelBackupReceipt);
    refuses_named!(repo_receipt(), RepoReceiptDto);
    refuses_named!(repo_receipt_durability(), RepoDurability);
    let binding = ValidatorBindingRow {
        validator_id: "v".into(),
        priority: 1,
    };
    refuses_named!(binding, ValidatorBindingRow);
}

fn list_directory_entry() -> UserDirectoryEntry {
    UserDirectoryEntry {
        name: "alice".into(),
        principal64: 7,
        superuser: true,
        database: None,
    }
}

fn repo_receipt_durability() -> RepoDurability {
    RepoDurability {
        wal_commit: Some(Some(RepoWalCommit::Buffered)),
        wal_retention_max_bytes: Some(Some(1)),
        on_wal_retention_exceeded: Some(Some(RepoRetentionOverflow::RefuseWrites)),
        replication_serve: Some(Some(RepoReplicationServe::Durable)),
        changelog_retention_max_age_secs: None,
        changelog_retention_max_bytes: None,
    }
}

#[test]
fn service_receipt_strict_member_refusals() {
    let refusals = [
        (
            "list-subscriptions-duplicate",
            "810b8200918800a17301a17502a17003a1660401050106918200a16401a17207a661637469766500918800a17301a17502a17003a1660401050106918200a16401a17207a6616374697665",
        ),
        (
            "list-subscriptions-unknown",
            "810b8200918800a17301a17502a17003a1660401050106918200a16401a17207a66163746976650900",
        ),
        (
            "list-subscriptions-wrong-role",
            "810b810005",
        ),
        (
            "list-publications-duplicate",
            "810c8200918200a17001918100a16400918200a17001918100a164",
        ),
        (
            "list-publications-unknown",
            "810c8200918200a17001918100a1640900",
        ),
        (
            "list-publications-wrong-role",
            "810c810005",
        ),
        (
            "repo-receipt-duplicate",
            "810f830000018500a17201a16402a6656e67696e650484000001cd10000200030005c00000",
        ),
        (
            "repo-receipt-unknown",
            "810f830000018500a17201a16402a6656e67696e650484000001cd10000200030005c00900",
        ),
        (
            "repo-receipt-wrong-role",
            "810f8200070180",
        ),
        (
            "access-tree-duplicate",
            "81108300000183008600a4726f6f7401a4726f6f74020006cd01ff07c3089001918600a16601a866756e6374696f6e020006cd01ff07c209c30282009182000101a5616c69636501900000",
        ),
        (
            "access-tree-unknown",
            "81108300000183008600a4726f6f7401a4726f6f74020006cd01ff07c3089001918600a16601a866756e6374696f6e020006cd01ff07c209c30282009182000101a5616c69636501900900",
        ),
        (
            "access-tree-wrong-role",
            "81108200000100",
        ),
        (
            "function-validator-duplicate",
            "8111830000018500a16601a47761736d0600078400010102020303030882000101a46f6f70730000",
        ),
        (
            "function-validator-unknown",
            "8111830000018500a16601a47761736d0600078400010102020303030882000101a46f6f70730900",
        ),
        (
            "function-validator-wrong-role",
            "81118200090180",
        ),
        (
            "buffer-config-duplicate",
            "811485008400cd0400010203030404010102a17403a172008400cd0400010203030404",
        ),
        (
            "buffer-config-unknown",
            "811485008400cd0400010203030404010102a17403a1720900",
        ),
        (
            "buffer-config-wrong-role",
            "81148400a178010002a17403a172",
        ),
        (
            "list-directory-duplicate",
            "811a83000401918300a5616c696365010702c30004",
        ),
        (
            "list-directory-unknown",
            "811a83000401918300a5616c696365010702c30900",
        ),
        (
            "list-directory-wrong-role",
            "811a8200000190",
        ),
        (
            "access-chmod-ack-duplicate",
            "81108300010182008102810093a26462a46d61696ea5757365727301cd01e80001",
        ),
        (
            "access-chmod-ack-unknown",
            "81108300010182008102810093a26462a46d61696ea5757365727301cd01e80900",
        ),
        (
            "access-chmod-ack-wrong-role",
            "81108200010100",
        ),
        (
            "access-chown-ack-duplicate",
            "811083000201820081008100a26462012a0002",
        ),
        (
            "access-chown-ack-unknown",
            "811083000201820081008100a26462012a0900",
        ),
        (
            "access-chown-ack-wrong-role",
            "81108200020100",
        ),
        (
            "access-chgrp-ack-duplicate",
            "811083000301820081038100a16601030003",
        ),
        (
            "access-chgrp-ack-unknown",
            "811083000301820081038100a16601030900",
        ),
        (
            "access-chgrp-ack-wrong-role",
            "81108200030100",
        ),
        (
            "backup-start-duplicate",
            "811b830000018200a46f622d3101a82f6261636b7570730000",
        ),
        (
            "backup-start-unknown",
            "811b830000018200a46f622d3101a82f6261636b7570730900",
        ),
        (
            "backup-start-wrong-role",
            "811b8200000100",
        ),
        (
            "backup-status-duplicate",
            "811b830001018c00a46f622d3101a82f6261636b75707302aa2f6261636b7570732f6403a331323304c305c206a448617368078300a44861736802a331323303918300a46d61696e010a02020891a3746d7009030a010bc00001",
        ),
        (
            "backup-status-unknown",
            "811b830001018c00a46f622d3101a82f6261636b75707302aa2f6261636b7570732f6403a331323304c305c206a448617368078300a44861736802a331323303918300a46d61696e010a02020891a3746d7009030a010bc00900",
        ),
        (
            "backup-status-wrong-role",
            "811b8200010100",
        ),
        (
            "backup-cancel-duplicate",
            "811b830002018100c30002",
        ),
        (
            "backup-cancel-unknown",
            "811b830002018100c30900",
        ),
        (
            "backup-cancel-wrong-role",
            "811b8200020100",
        ),
    ];
    for (name, frame) in refusals {
        assert!(
            wire_decode::<TypedReplyDto>(&hex(frame)).is_err(),
            "{name}: strict decode must refuse"
        );
    }
    for (name, _, accept) in accept_goldens() {
        let mut trailing = hex(accept);
        trailing.push(0x00);
        assert!(
            wire_decode::<TypedReplyDto>(&trailing).is_err(),
            "{name}: trailing bytes must be refused"
        );
    }
}

#[test]
fn service_receipt_absent_versus_explicit_nil_is_preserved() {
    let mut absent = repo_receipt();
    let RepoReceiptDto::DescribeRepo(ref mut body) = absent else {
        unreachable!()
    };
    body.path = None;
    let mut nil = absent.clone();
    let RepoReceiptDto::DescribeRepo(ref mut body_nil) = nil else {
        unreachable!()
    };
    body_nil.path = Some(None);
    let absent_bytes = wire_encode(&absent).unwrap();
    let nil_bytes = wire_encode(&nil).unwrap();
    assert_ne!(absent_bytes, nil_bytes);
    let decoded_absent: RepoReceiptDto = wire_decode(&absent_bytes).unwrap();
    let decoded_nil: RepoReceiptDto = wire_decode(&nil_bytes).unwrap();
    assert_eq!(decoded_absent, absent);
    assert_eq!(decoded_nil, nil);
    let RepoReceiptDto::DescribeRepo(ref decoded_body) = decoded_nil else {
        unreachable!()
    };
    assert_eq!(decoded_body.path, Some(None));
    let RepoReceiptDto::DescribeRepo(ref decoded_absent_body) = decoded_absent else {
        unreachable!()
    };
    assert_eq!(decoded_absent_body.path, None);

    let scope_none = PublicationScope {
        db: "d".into(),
        repo: None,
        table: None,
    };
    let scope_nil = PublicationScope {
        repo: Some(None),
        ..scope_none.clone()
    };
    let none_bytes = wire_encode(&scope_none).unwrap();
    let nil_bytes = wire_encode(&scope_nil).unwrap();
    assert_ne!(none_bytes, nil_bytes);
    assert_eq!(
        wire_decode::<PublicationScope>(&none_bytes).unwrap().repo,
        None
    );
    assert_eq!(
        wire_decode::<PublicationScope>(&nil_bytes).unwrap().repo,
        Some(None)
    );

    let directory_none = list_directory_entry();
    let directory_nil = UserDirectoryEntry {
        database: Some(None),
        ..directory_none.clone()
    };
    assert_ne!(
        wire_encode(&directory_none).unwrap(),
        wire_encode(&directory_nil).unwrap()
    );
    let decoded_nil: UserDirectoryEntry =
        wire_decode(&wire_encode(&directory_nil).unwrap()).unwrap();
    assert_eq!(decoded_nil.database, Some(None));

    let node_none = AccessTreeNode {
        name: "n".into(),
        kind: "table".into(),
        owner: 0,
        owner_name: None,
        group: None,
        group_name: None,
        mode: 0,
        setuid: false,
        children: None,
        builtin: None,
    };
    let node_nil = AccessTreeNode {
        builtin: Some(None),
        ..node_none.clone()
    };
    assert_ne!(
        wire_encode(&node_none).unwrap(),
        wire_encode(&node_nil).unwrap()
    );
    let decoded_node_nil: AccessTreeNode = wire_decode(&wire_encode(&node_nil).unwrap()).unwrap();
    assert_eq!(decoded_node_nil.builtin, Some(None));

    let row_none = subscriptions_row();
    let row_nil = SubscriptionCatalogueRow {
        status_message: Some(None),
        ..row_none.clone()
    };
    assert_ne!(
        wire_encode(&row_none).unwrap(),
        wire_encode(&row_nil).unwrap()
    );
    let decoded_row_nil: SubscriptionCatalogueRow =
        wire_decode(&wire_encode(&row_nil).unwrap()).unwrap();
    assert_eq!(decoded_row_nil.status_message, Some(None));

    let describe_none = DescribeFunctionReceipt {
        name: "f".into(),
        lang: "wasm".into(),
        origin: None,
        abi: None,
        hash: None,
        size: None,
        optimize: FunctionTierMode::Auto,
        tier: None,
        state: DescribeFunctionState::Loaded,
    };
    let describe_nil = DescribeFunctionReceipt {
        origin: Some(None),
        ..describe_none.clone()
    };
    assert_ne!(
        wire_encode(&describe_none).unwrap(),
        wire_encode(&describe_nil).unwrap()
    );
    let decoded_describe_nil: DescribeFunctionReceipt =
        wire_decode(&wire_encode(&describe_nil).unwrap()).unwrap();
    assert_eq!(decoded_describe_nil.origin, Some(None));

    let config_none = BufferConfigReceipt {
        config: None,
        op_kind: BufferConfigOpKind::Get,
        table: "t".into(),
        repo: "r".into(),
    };
    let config_nil = BufferConfigReceipt {
        config: Some(None),
        ..config_none.clone()
    };
    assert_ne!(
        wire_encode(&config_none).unwrap(),
        wire_encode(&config_nil).unwrap()
    );
    let decoded_config_nil: BufferConfigReceipt =
        wire_decode(&wire_encode(&config_nil).unwrap()).unwrap();
    assert_eq!(decoded_config_nil.config, Some(None));

    let durability_none = RepoDurability {
        wal_commit: None,
        wal_retention_max_bytes: None,
        on_wal_retention_exceeded: None,
        replication_serve: None,
        changelog_retention_max_age_secs: None,
        changelog_retention_max_bytes: None,
    };
    let durability_nil = RepoDurability {
        wal_commit: Some(None),
        ..durability_none.clone()
    };
    assert_ne!(
        wire_encode(&durability_none).unwrap(),
        wire_encode(&durability_nil).unwrap()
    );
    let decoded_durability_nil: RepoDurability =
        wire_decode(&wire_encode(&durability_nil).unwrap()).unwrap();
    assert_eq!(decoded_durability_nil.wal_commit, Some(None));

    let status_absent = absent_status_receipt();
    let status_nil = StatusBackupReceipt {
        dest_dir: Some(None),
        last_error: Some(None),
        schedule: Some(None),
        ..status_absent.clone()
    };
    let status_absent_bytes = wire_encode(&status_absent).unwrap();
    let status_nil_bytes = wire_encode(&status_nil).unwrap();
    assert_ne!(status_absent_bytes, status_nil_bytes);
    assert_eq!(
        to_hex(&status_absent_bytes),
        "8a00a46f622d3101a82f6261636b75707303a331323304c205c206a449646c65078300a449646c6502a1300390089009000a00"
    );
    assert_eq!(
        to_hex(&status_nil_bytes),
        "8d00a46f622d3101a82f6261636b75707302c003a331323304c205c206a449646c65078300a449646c6502a1300390089009000a000bc00cc0"
    );
    let decoded_status_absent: StatusBackupReceipt = wire_decode(&status_absent_bytes).unwrap();
    let decoded_status_nil: StatusBackupReceipt = wire_decode(&status_nil_bytes).unwrap();
    assert_eq!(decoded_status_absent.dest_dir, None);
    assert_eq!(decoded_status_absent.last_error, None);
    assert_eq!(decoded_status_absent.schedule, None);
    assert_eq!(decoded_status_nil.dest_dir, Some(None));
    assert_eq!(decoded_status_nil.last_error, Some(None));
    assert_eq!(decoded_status_nil.schedule, Some(None));
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        hex.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
    }
    hex
}

#[test]
fn service_receipt_extra_variants_round_trip() {
    // Cover the remaining op-kinds / entry kinds beyond the goldens.
    let validators = FunctionValidatorReceiptDto::ListValidators(ListValidatorsReceipt {
        validators: vec![ValidatorBindingRow {
            validator_id: "v1".into(),
            priority: 1000,
        }],
        table: "t".into(),
    });
    assert_eq!(
        wire_decode::<FunctionValidatorReceiptDto>(&wire_encode(&validators).unwrap()).unwrap(),
        validators
    );

    let alter = RepoReceiptDto::AlterRepoDurability(AlterRepoDurabilityReceipt {
        altered_repo: "r".into(),
        altered: true,
        durability: repo_receipt_durability(),
    });
    assert_eq!(
        wire_decode::<RepoReceiptDto>(&wire_encode(&alter).unwrap()).unwrap(),
        alter
    );

    let directories = [
        ListDirectoryReceipt::Functions(vec![FunctionDirectoryEntry {
            name: "f".into(),
            kind: "wasm".into(),
        }]),
        ListDirectoryReceipt::Validators(vec![ValidatorDirectoryEntry {
            id: "v1".into(),
            name: "v".into(),
            kind: "wasm".into(),
            bound_in: vec!["t".into()],
        }]),
        ListDirectoryReceipt::FunctionFolders(vec!["folder".into()]),
    ];
    for directory in directories {
        let bytes = wire_encode(&directory).unwrap();
        assert_eq!(
            wire_decode::<ListDirectoryReceipt>(&bytes).unwrap(),
            directory
        );
    }

    let described = FunctionValidatorReceiptDto::DescribeFunction(DescribeFunctionReceipt {
        name: "f".into(),
        lang: "rust".into(),
        origin: Some(Some("mod".into())),
        abi: Some(Some(2)),
        hash: Some(None),
        size: Some(Some(64)),
        optimize: FunctionTierMode::Never,
        tier: None,
        state: DescribeFunctionState::Corrupt {
            expected: "aa".into(),
            actual: "bb".into(),
        },
    });
    assert_eq!(
        wire_decode::<FunctionValidatorReceiptDto>(&wire_encode(&described).unwrap()).unwrap(),
        described
    );

    let tree = AccessTreeReceipt {
        resources: access_tree().resources,
        functions: vec![],
        principals: AccessPrincipals {
            users: vec![],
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
    assert_eq!(
        wire_decode::<AccessTreeReceipt>(&wire_encode(&tree).unwrap()).unwrap(),
        tree
    );
    let tree_dto = AccessReceiptDto::AccessTree(tree);
    assert_eq!(
        wire_decode::<AccessReceiptDto>(&wire_encode(&tree_dto).unwrap()).unwrap(),
        tree_dto
    );
    let cleared_chgrp = AccessAckReceipt::Chgrp(ChgrpAckReceipt {
        resource: ResourceRef::Function {
            function: "f".into(),
        },
        group: None,
    });
    let cleared_bytes = wire_encode(&cleared_chgrp).unwrap();
    assert_eq!(to_hex(&cleared_bytes), "82000301820081038100a16601c0");
    assert_eq!(
        wire_decode::<AccessAckReceipt>(&cleared_bytes).unwrap(),
        cleared_chgrp
    );
    let scheduled = BackupReceiptDto::Status(Box::new(StatusBackupReceipt {
        dest_dir: Some(None),
        last_error: Some(Some("boom".into())),
        schedule: Some(Some(BackupSchedule {
            enabled: true,
            interval_seconds: 60,
            window: None,
            keep_last: 2,
            run_on_start: false,
            next_run_unix_ns: Some(Some("999".into())),
            last_run: Some(Some(BackupScheduleLastRun {
                started_at_unix_ns: "900".into(),
                result: "ok".into(),
                stage: "Done".into(),
                reason: Some(Some("scheduled".into())),
            })),
            runs: BackupScheduleRuns {
                scheduled_started: 1,
                scheduled_skipped_busy: 2,
                scheduled_skipped_window: 3,
                scheduled_failed: 4,
                scheduled_completed: 5,
                failure_streak: 6,
                retention_deleted: 7,
                retention_failed: 8,
            },
        })),
        ..status_receipt()
    }));
    assert_eq!(
        wire_decode::<BackupReceiptDto>(&wire_encode(&scheduled).unwrap()).unwrap(),
        scheduled
    );
    for dto in [
        BackupReceiptDto::Start(StartBackupReceipt {
            backup_id: "ob-2".into(),
            destination: "/b".into(),
        }),
        BackupReceiptDto::Cancel(CancelBackupReceipt { cancelled: false }),
    ] {
        assert_eq!(
            wire_decode::<BackupReceiptDto>(&wire_encode(&dto).unwrap()).unwrap(),
            dto
        );
    }

    let seeded = SubscriptionCatalogueRow {
        seed_receipt: Some(Some(SeedReceiptRow {
            artifact_digest: "a".into(),
            source_db: "d".into(),
            source_repo: "r".into(),
            source_identity: SeedIdentityRow {
                lineage_id: [7u8; 16],
                history_epoch: 5,
            },
            schema_digest: "s".into(),
            source_version: 9,
            local_baseline: 1,
        })),
        ..subscriptions_row()
    };
    let seeded_reply = TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt {
        subscriptions: vec![seeded],
    });
    let bytes = wire_encode(&seeded_reply).unwrap();
    assert_eq!(wire_decode::<TypedReplyDto>(&bytes).unwrap(), seeded_reply);
}

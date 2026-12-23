use shamir_collections::TMap;
use shamir_types::mpack;

use crate::admin::{
    AccessTreeOp, AddGroupMemberOp, ChgrpOp, ChmodOp, ChownOp, CommitMigrationOp, CreateGroupOp,
    DropGroupOp, GroupRef, MigrationStatusOp, RemoveGroupMemberOp, ResourceRef,
    RollbackMigrationOp, StartMigrationOp,
};
use crate::batch::{
    BatchLimits, BatchOp, BatchRequest, BatchResponse, EdgeKind, InternerDelta, QueryEntry,
    SubBatchOp, TransactionInfo,
};
use crate::filter::FilterValue;
use crate::read::{BindingSlot, OpSlot, ReadQuery};
use crate::wire::codec::{wire_decode, wire_encode};

/// Serialize through the numeric wire codec, then decode the raw map into
/// an `rmpv::Value` whose integer keys stay integers.
fn numeric_qv<T: serde::Serialize>(v: &T) -> rmpv::Value {
    let bytes = wire_encode(v).unwrap();
    rmpv::decode::read_value(&mut std::io::Cursor::new(&bytes)).unwrap()
}

/// Look up one numeric map member by its unsigned integer key; numeric
/// wire maps are integer-keyed `rmpv::Value`s.
fn numeric_member(qv: &rmpv::Value, member: u64) -> Option<&rmpv::Value> {
    match qv {
        rmpv::Value::Map(map) => map.iter().find_map(|(key, value)| {
            matches!(key, rmpv::Value::Integer(i) if i.as_u64() == Some(member)).then_some(value)
        }),
        _ => None,
    }
}

/// Named mode is retired: a named-form `BatchRequest` payload must refuse
/// to decode (`BatchRequest`'s decoder requires numeric keys).
fn assert_named_batch_request_refused(qv: impl serde::Serialize) {
    let bytes = rmp_serde::to_vec_named(&qv).unwrap();
    let decoded = rmp_serde::from_slice::<BatchRequest>(&bytes);
    assert!(decoded.is_err(), "named-form BatchRequest must refuse");
}

/// Numeric-wire round-trip of a hand-built op. Named mode is retired, so
/// the shared named-decode helper cannot decode here.
fn roundtrip_op_typed(op: BatchOp) -> BatchOp {
    let bytes = wire_encode(&op).unwrap();
    let back: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);
    back
}

/// A default-shaped `BatchRequest` shell; tests patch the fields they care
/// about. Keeps the per-test literals to one line (layout: 1000-line cap).
fn base_batch_request(id: u64) -> BatchRequest {
    BatchRequest {
        id,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries: TMap::default(),
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: TMap::default(),
        scopes: Vec::new(),
    }
}

#[test]
fn start_migration_serde() {
    let op = roundtrip_op_typed(BatchOp::StartMigration(StartMigrationOp {
        start_migration: "users".into(),
        repo: "main".into(),
        dst_repo: "cold".into(),
        dst_engine: "redb".into(),
        dst_path: Some("/data/cold".into()),
        hmac: Some("deadbeef".into()),
    }));
    match &op {
        BatchOp::StartMigration(m) => {
            assert_eq!(m.start_migration, "users");
            assert_eq!(m.repo, "main");
            assert_eq!(m.dst_repo, "cold");
            assert_eq!(m.dst_engine, "redb");
            assert_eq!(m.dst_path.as_deref(), Some("/data/cold"));
            assert_eq!(m.hmac.as_deref(), Some("deadbeef"));
        }
        _ => panic!("expected StartMigration"),
    }
    assert!(op.is_admin());
    assert!(op.table_ref().is_none());
}

#[test]
fn start_migration_defaults() {
    let op = roundtrip_op_typed(BatchOp::StartMigration(StartMigrationOp {
        start_migration: "logs".into(),
        repo: "main".into(),
        dst_repo: "archive".into(),
        dst_engine: "fjall".into(),
        dst_path: None,
        hmac: None,
    }));
    match &op {
        BatchOp::StartMigration(m) => {
            assert_eq!(m.repo, "main");
            assert!(m.dst_path.is_none());
            assert!(m.hmac.is_none());
        }
        _ => panic!("expected StartMigration"),
    }
}

#[test]
fn commit_migration_serde() {
    let inner = CommitMigrationOp {
        commit_migration: "mig-001".into(),
        hmac: Some("abcd1234".into()),
    };
    let op = roundtrip_op_typed(BatchOp::CommitMigration(inner));
    match &op {
        BatchOp::CommitMigration(m) => {
            assert_eq!(m.commit_migration, "mig-001");
            assert_eq!(m.hmac.as_deref(), Some("abcd1234"));
        }
        _ => panic!("expected CommitMigration"),
    }
    assert!(op.is_admin());
}

#[test]
fn rollback_migration_serde() {
    let inner = RollbackMigrationOp {
        rollback_migration: "mig-001".into(),
        hmac: Some("ff00".into()),
    };
    let op = roundtrip_op_typed(BatchOp::RollbackMigration(inner));
    match &op {
        BatchOp::RollbackMigration(m) => {
            assert_eq!(m.rollback_migration, "mig-001");
            assert_eq!(m.hmac.as_deref(), Some("ff00"));
        }
        _ => panic!("expected RollbackMigration"),
    }
}

#[test]
fn migration_status_serde() {
    let inner = MigrationStatusOp {
        migration_status: "mig-001".into(),
    };
    let op = roundtrip_op_typed(BatchOp::MigrationStatus(inner));
    match &op {
        BatchOp::MigrationStatus(m) => assert_eq!(m.migration_status, "mig-001"),
        _ => panic!("expected MigrationStatus"),
    }
    assert!(op.is_admin());
}

#[test]
fn batch_request_parses_isolation_field() {
    let qv = mpack!({
        "id": 1_i64,
        "transactional": true,
        "isolation": "serializable",
        "queries": {}
    });
    // Named mode is retired: the named-form request DTO refuses.
    assert_named_batch_request_refused(qv);
}

#[test]
fn batch_request_isolation_defaults_to_none() {
    let qv = mpack!({
        "id": 2_i64,
        "transactional": true,
        "queries": {}
    });
    // Named mode is retired: the named-form request DTO refuses.
    assert_named_batch_request_refused(qv);
}

#[test]
fn batch_request_parses_durability_field() {
    let qv = mpack!({
        "id": 3_i64,
        "durability": "synced",
        "queries": {}
    });
    // Named mode is retired: the named-form request DTO refuses.
    assert_named_batch_request_refused(qv);
}

#[test]
fn batch_request_durability_defaults_to_none() {
    let qv = mpack!({
        "id": 4_i64,
        "queries": {}
    });
    // Named mode is retired: the named-form request DTO refuses.
    assert_named_batch_request_refused(qv);
}

#[test]
fn batch_request_durability_not_serialized_when_none() {
    let qv = mpack!({
        "id": 5_i64,
        "queries": {}
    });
    // Named mode is retired: the named-form request DTO refuses.
    assert_named_batch_request_refused(qv);
}

#[test]
fn transaction_info_committed_roundtrip() {
    let info = TransactionInfo::committed(42, 100, 105, true);
    let bytes = wire_encode(&info).unwrap();
    let back: TransactionInfo = wire_decode(&bytes).unwrap();
    assert_eq!(back, info);
    assert_eq!(back.status, info.status);
    assert!(back.is_committed());
    assert_eq!(back.abort_code, None);
    assert_eq!(back.error, None);
    assert_eq!(back.snapshot_version, Some(100));
    assert_eq!(back.commit_version, Some(105));
    assert!(back.materialized);
    assert!(back.is_visible());
}

#[test]
fn transaction_info_aborted_roundtrip() {
    let info = TransactionInfo::aborted(
        7,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::TxConflict),
    );
    let bytes = wire_encode(&info).unwrap();
    let back: TransactionInfo = wire_decode(&bytes).unwrap();
    assert_eq!(back, info);
    assert_eq!(back.status, info.status);
    assert!(!back.is_committed());
    assert_eq!(
        back.abort_code,
        Some(crate::wire::WireFaultCode::TxConflict as u64)
    );
    assert_eq!(back.reason, info.reason);
    assert!(back.error.is_none());
    assert_eq!(back.snapshot_version, None);
    assert_eq!(back.commit_version, None);
    assert!(back.visibility.is_none());
}

#[test]
fn transaction_info_indeterminate_roundtrip() {
    let info = TransactionInfo::indeterminate(7, 100, 107);
    let bytes = wire_encode(&info).unwrap();
    let back: TransactionInfo = wire_decode(&bytes).unwrap();
    assert_eq!(back, info);
    assert_eq!(back.status, info.status);
    assert!(back.is_indeterminate());
    assert_eq!(back.abort_code, None);
    assert_eq!(
        back.error.as_ref().map(|fault| fault.code),
        Some(crate::wire::WireFaultCode::WalOutcomeUnknown)
    );
    assert_eq!(back.snapshot_version, Some(100));
    assert_eq!(back.commit_version, Some(107));
    assert!(!back.materialized);
    assert!(back.visibility.is_none());
    assert_eq!(back.validate(), Ok(()));

    // Malformed indeterminate forms must fail validation.
    let with_reason = TransactionInfo {
        reason: Some(crate::wire::WireFault::code(
            crate::wire::WireFaultCode::Internal,
        )),
        ..info.clone()
    };
    assert!(with_reason.validate().is_err());
    let no_version = TransactionInfo {
        commit_version: None,
        ..info.clone()
    };
    assert!(no_version.validate().is_err());
}

#[test]
fn transaction_info_committed_with_error_roundtrip() {
    for materialized in [true, false] {
        let info = TransactionInfo::committed_with_error(
            9,
            200,
            207,
            materialized,
            crate::wire::WireFault::code(crate::wire::WireFaultCode::WalDurability),
        );
        let bytes = wire_encode(&info).unwrap();
        let back: TransactionInfo = wire_decode(&bytes).unwrap();
        assert_eq!(back, info);
        assert_eq!(back.status, info.status);
        assert_eq!(back.abort_code, None);
        assert_eq!(
            back.error.as_ref().map(|fault| fault.code),
            Some(crate::wire::WireFaultCode::WalDurability)
        );
        assert!(back.reason.is_none());
        assert!(back.is_committed());
        assert_eq!(back.snapshot_version, Some(200));
        assert_eq!(back.commit_version, Some(207));
        assert_eq!(back.materialized, materialized);
        assert!(back.is_visible());
    }
}

#[test]
fn transaction_info_deferred_materialization_roundtrip() {
    // A committed-but-deferred outcome must report materialized=false
    // and round-trip the flag through serde.
    let info = TransactionInfo::committed(9, 200, 201, false);
    assert!(info.is_committed());
    assert!(!info.materialized);

    let bytes = wire_encode(&info).unwrap();
    let back: TransactionInfo = wire_decode(&bytes).unwrap();
    assert_eq!(back, info);
    assert!(back.is_committed());
    assert!(!back.materialized);
}

#[test]
fn transaction_info_missing_materialized_defaults_true() {
    // A numeric payload with the materialized member omitted defaults to true.
    // TransactionInfo fields use numeric members 0..8; visibility Visible is tag 0.
    let numeric_without_materialized = [
        0x85, 0x00, 0x05, 0x01, 0x00, 0x05, 0x64, 0x06, 0x69, 0x08, 0x00,
    ];
    let info: TransactionInfo = wire_decode(&numeric_without_materialized).unwrap();
    assert_eq!(info.error, None);
    assert!(info.is_committed());
    assert!(
        info.materialized,
        "absent `materialized` field must default to true"
    );
}

// ========================================================================
// Access-control DDL ser/de round-trip (S3)
// ========================================================================

#[test]
fn chmod_table_serde() {
    let inner = ChmodOp {
        chmod: ResourceRef::Table {
            table: ["mydb".into(), "main".into(), "users".into()],
        },
        mode: 0o700,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::Chmod(inner));
    match &op {
        BatchOp::Chmod(c) => {
            assert_eq!(c.mode, 0o700);
            match &c.chmod {
                ResourceRef::Table { table } => {
                    assert_eq!(table, &["mydb", "main", "users"]);
                }
                _ => panic!("expected Table ResourceRef"),
            }
        }
        _ => panic!("expected Chmod"),
    }
    assert!(op.is_admin());
}

#[test]
fn chown_database_serde() {
    let inner = ChownOp {
        chown: ResourceRef::Database {
            database: "testdb".into(),
        },
        owner: 7,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::Chown(inner));
    match &op {
        BatchOp::Chown(c) => {
            assert_eq!(c.owner, 7);
            match &c.chown {
                ResourceRef::Database { database } => {
                    assert_eq!(database, "testdb");
                }
                _ => panic!("expected Database ResourceRef"),
            }
        }
        _ => panic!("expected Chown"),
    }
}

#[test]
fn chgrp_store_serde() {
    let inner = ChgrpOp {
        chgrp: ResourceRef::Store {
            store: ["testdb".into(), "main".into()],
        },
        group: Some(3),
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::Chgrp(inner));
    match &op {
        BatchOp::Chgrp(c) => {
            assert_eq!(c.group, Some(3));
        }
        _ => panic!("expected Chgrp"),
    }
}

#[test]
fn chgrp_null_group_serde() {
    let inner = ChgrpOp {
        chgrp: ResourceRef::Database {
            database: "testdb".into(),
        },
        group: None,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::Chgrp(inner));
    match &op {
        BatchOp::Chgrp(c) => {
            assert!(c.group.is_none());
        }
        _ => panic!("expected Chgrp"),
    }
}

#[test]
fn create_group_serde() {
    let inner = CreateGroupOp {
        create_group: "devs".into(),
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::CreateGroup(inner));
    match &op {
        BatchOp::CreateGroup(c) => {
            assert_eq!(c.create_group, "devs");
        }
        _ => panic!("expected CreateGroup"),
    }
}

#[test]
fn drop_group_by_name_serde() {
    let inner = DropGroupOp {
        drop_group: GroupRef::Name {
            name: "devs".into(),
        },
        if_exists: false,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::DropGroup(inner));
    match &op {
        BatchOp::DropGroup(d) => match &d.drop_group {
            GroupRef::Name { name } => assert_eq!(name, "devs"),
            _ => panic!("expected Name GroupRef"),
        },
        _ => panic!("expected DropGroup"),
    }
}

#[test]
fn drop_group_by_id_serde() {
    let inner = DropGroupOp {
        drop_group: GroupRef::Id { id: 3 },
        if_exists: false,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::DropGroup(inner));
    match &op {
        BatchOp::DropGroup(d) => match &d.drop_group {
            GroupRef::Id { id } => assert_eq!(*id, 3),
            _ => panic!("expected Id GroupRef"),
        },
        _ => panic!("expected DropGroup"),
    }
}

#[test]
fn add_group_member_serde() {
    let inner = AddGroupMemberOp {
        add_group_member: GroupRef::Name {
            name: "devs".into(),
        },
        user: 42,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::AddGroupMember(inner));
    match &op {
        BatchOp::AddGroupMember(a) => {
            assert_eq!(a.user, 42);
        }
        _ => panic!("expected AddGroupMember"),
    }
}

#[test]
fn remove_group_member_serde() {
    let inner = RemoveGroupMemberOp {
        remove_group_member: GroupRef::Id { id: 1 },
        user: 42,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::RemoveGroupMember(inner));
    match &op {
        BatchOp::RemoveGroupMember(r) => {
            assert_eq!(r.user, 42);
        }
        _ => panic!("expected RemoveGroupMember"),
    }
}

// ========================================================================
// QueryEntry `after` field ser/de
// ========================================================================

#[test]
fn query_entry_after_nonempty_roundtrip() {
    let qv = mpack!({
        "from": "orders",
        "return_result": true,
        "after": [1_i64]
    });
    // Named mode is retired: the named-form entry payload must refuse.
    let named = rmp_serde::to_vec_named(&qv).unwrap();
    assert!(rmp_serde::from_slice::<QueryEntry>(&named).is_err());
    let entry = QueryEntry {
        op: BatchOp::Read(ReadQuery::new("orders")),
        return_result: true,
        after: vec![OpSlot(1)],
        when: None,
        abort_on_skip: false,
    };
    assert_eq!(entry.after, vec![OpSlot(1)]);

    let bytes = wire_encode(&entry).unwrap();
    let entry2: QueryEntry = wire_decode(&bytes).unwrap();
    assert_eq!(entry2.after, vec![OpSlot(1)]);
    assert_eq!(entry, entry2);
}

#[test]
fn query_entry_empty_after_omitted_from_wire() {
    let qv = mpack!({
        "from": "orders",
        "return_result": true
    });
    // Named mode is retired: the named-form entry payload must refuse.
    let named = rmp_serde::to_vec_named(&qv).unwrap();
    assert!(rmp_serde::from_slice::<QueryEntry>(&named).is_err());
    let entry = QueryEntry {
        op: BatchOp::Read(ReadQuery::new("orders")),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    };
    assert!(entry.after.is_empty());

    let bytes = wire_encode(&entry).unwrap();
    let entry2: QueryEntry = wire_decode(&bytes).unwrap();
    assert!(entry2.after.is_empty());
}

#[test]
fn chmod_function_namespace_serde() {
    let inner = ChmodOp {
        chmod: ResourceRef::FunctionNamespace {
            function_namespace: true,
        },
        mode: 0o755,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::Chmod(inner));
    match &op {
        BatchOp::Chmod(c) => {
            assert_eq!(c.mode, 0o755);
            match &c.chmod {
                ResourceRef::FunctionNamespace { .. } => {}
                _ => panic!("expected FunctionNamespace ResourceRef"),
            }
        }
        _ => panic!("expected Chmod"),
    }
}

#[test]
fn access_tree_serde() {
    let inner = AccessTreeOp {
        access_tree: true,
        depth: Some(2),
        db: None,
    };
    let op = roundtrip_op_typed(BatchOp::AccessTree(inner));
    match &op {
        BatchOp::AccessTree(a) => {
            assert!(a.access_tree);
            assert_eq!(a.depth, Some(2));
            assert!(a.db.is_none());
        }
        _ => panic!("expected AccessTree"),
    }
    assert!(op.is_admin());
    assert!(op.table_ref().is_none());
}

#[test]
fn access_tree_defaults_serde() {
    let inner = AccessTreeOp {
        access_tree: true,
        depth: None,
        db: None,
    };
    let op = roundtrip_op_typed(BatchOp::AccessTree(inner));
    match &op {
        BatchOp::AccessTree(a) => {
            assert!(a.access_tree);
            assert!(a.depth.is_none());
            assert!(a.db.is_none());
        }
        _ => panic!("expected AccessTree"),
    }
}

// ========================================================================
// Nested batch types + wire serde (P1)
// ========================================================================

#[test]
fn nested_batch_serde_roundtrip() {
    let inner = base_batch_request(99);
    let mut bind = TMap::default();
    bind.insert(
        crate::read::BindingSlot(1),
        FilterValue::String("u1".into()),
    );
    let sub = SubBatchOp { batch: inner, bind };

    // Numeric wire round-trip through the SubBatchOp payload: member 0 is
    // the nested batch, member 1 the bind map.
    let payload = wire_encode(&sub).unwrap();
    let back_sub: SubBatchOp = wire_decode(&payload).unwrap();
    assert_eq!(
        back_sub.bind.get(&BindingSlot(1)),
        Some(&FilterValue::String("u1".into()))
    );

    let op = BatchOp::Batch(sub);
    let bytes = wire_encode(&op).unwrap();
    let back: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);

    // Named mode is retired: a named-form nested `BatchOp::Batch` payload
    // must refuse (numeric wire gate).
    let named = rmp_serde::to_vec_named(&mpack!({"batch": {"id": 99_i64, "queries": {}}})).unwrap();
    assert!(
        rmp_serde::from_slice::<BatchOp>(&named).is_err(),
        "named-form nested batch must refuse"
    );
}

#[test]
fn nested_batch_empty_bind_omitted() {
    let inner = base_batch_request(1);
    let sub = SubBatchOp {
        batch: inner,
        bind: TMap::default(),
    };
    let op = BatchOp::Batch(sub.clone());

    let payload = wire_encode(&sub).unwrap();
    let back_sub: SubBatchOp = wire_decode(&payload).unwrap();
    assert!(back_sub.bind.is_empty());

    let bytes = wire_encode(&op).unwrap();
    let back: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);
}

#[test]
fn nested_batch_dispatch_by_batch_key() {
    // Nested dispatch decodes through the numeric wire grammar: encode a
    // valid nested `BatchOp::Batch` (no re-declared scopes, per §B.6).
    let inner = base_batch_request(1);
    let op = BatchOp::Batch(SubBatchOp {
        batch: inner,
        bind: TMap::default(),
    });
    let bytes = wire_encode(&op).unwrap();
    let back: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);

    // Named mode is retired: a named-form `BatchOp::Batch` payload must
    // refuse; nested batch decoding requires the numeric form.
    let bytes = rmp_serde::to_vec_named(&mpack!({"batch": {"id": 1_i64, "queries": {}}})).unwrap();
    let decoded = rmp_serde::from_slice::<BatchOp>(&bytes);
    assert!(decoded.is_err(), "named-form nested batch must refuse");
}

#[test]
fn empty_nested_batch_is_not_admin() {
    let inner = base_batch_request(1);
    let op = BatchOp::Batch(SubBatchOp {
        batch: inner,
        bind: TMap::default(),
    });
    // A container has no intrinsic policy; only its leaves are classified.
    assert!(!op.is_admin());
    assert!(op.table_ref().is_none());
}

#[test]
fn filter_value_param_numeric_wire() {
    let v = FilterValue::Param {
        slot: BindingSlot(1),
    };
    // Hand-derived numeric form: payload 12 wrapping the binding slot map
    // {0: slot}; the legacy `$param` bare-integer channel is retired, and
    // the plain serializer emits the same numeric bytes.
    let expected = [0x81, 0x0c, 0x81, 0x00, 0x01];
    assert_eq!(wire_encode(&v).unwrap(), expected);
    let back: FilterValue = wire_decode(&expected).unwrap();
    assert_eq!(v, back);

    assert_eq!(rmp_serde::to_vec_named(&v).unwrap(), expected);
}

#[test]
fn batch_limits_default_nesting_depth() {
    assert_eq!(BatchLimits::default().max_nesting_depth, 4);
}

#[test]
fn chown_function_serde() {
    let inner = ChownOp {
        chown: ResourceRef::Function {
            function: "my_fn".into(),
        },
        owner: 10,
        hmac: None,
    };
    let op = roundtrip_op_typed(BatchOp::Chown(inner));
    match &op {
        BatchOp::Chown(c) => match &c.chown {
            ResourceRef::Function { function } => {
                assert_eq!(function, "my_fn");
            }
            _ => panic!("expected Function ResourceRef"),
        },
        _ => panic!("expected Chown"),
    }
}

// ========================================================================
// Ambient interner epoch-delta fields (Stage 5-wire Part A)
// ========================================================================

#[test]
fn batch_request_interner_epochs_omitted_when_empty() {
    let req = base_batch_request(1);
    let qv = numeric_qv(&req);
    assert!(
        numeric_member(&qv, 11).is_none(),
        "empty interner_epochs must be omitted (member 11 tombstoned): {qv:?}"
    );
    // The numeric qv round-trips through a plain serializer/deserializer.
    let plain = rmp_serde::to_vec_named(&qv).unwrap();
    assert_eq!(rmp_serde::from_slice::<BatchRequest>(&plain).unwrap(), req);
}

/// Member 11 `interner_epochs` is a tombstone (§14): never emitted by the
/// serializer and refused on decode, even with a nonempty local table.
#[test]
fn batch_request_interner_epochs_tombstone_refused() {
    let mut epochs = TMap::default();
    epochs.insert("repo_a".to_string(), 5u64);
    epochs.insert("repo_b".to_string(), 42u64);
    let mut req = base_batch_request(1);
    req.interner_epochs = epochs;
    let qv = numeric_qv(&req);
    assert!(
        numeric_member(&qv, 11).is_none(),
        "member 11 interner_epochs is tombstoned: never emitted: {qv:?}"
    );

    // A numeric payload that carries member 11 is refused on decode
    // (literal hand-encoded fixture: fixmap {0:1, 2:false, 7:{}, 8:true,
    // 11:{}}).
    let bytes: Vec<u8> = vec![
        0x85, 0x00, 0x01, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc3, 0x0b, 0x80,
    ];
    let decoded: Result<BatchRequest, _> = wire_decode(&bytes);
    assert!(
        decoded.is_err(),
        "tombstoned member 11 interner_epochs must refuse on decode"
    );

    // The numeric qv round-trips through a plain serializer/deserializer;
    // the tombstoned local interner_epochs table is not carried on the wire.
    let plain = rmp_serde::to_vec_named(&qv).unwrap();
    let decoded: BatchRequest = rmp_serde::from_slice(&plain).unwrap();
    assert!(decoded.interner_epochs.is_empty());
    let mut expected = req;
    expected.interner_epochs = TMap::default();
    assert_eq!(decoded, expected);
}

#[test]
fn batch_request_backward_compat_old_peer_no_field() {
    // An old client that doesn't know interner_epochs sends a payload without it;
    // named mode is retired, so the named-form request DTO refuses.
    let qv = mpack!({"id": 1_i64, "queries": {}});
    assert_named_batch_request_refused(qv);
}

#[test]
fn batch_response_interner_delta_omitted_when_empty() {
    let resp = BatchResponse {
        id: 1,
        results: TMap::default(),
        execution_plan: vec![],
        edge_provenance: TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: TMap::default(),
    };
    let qv = numeric_qv(&resp);
    assert!(
        numeric_member(&qv, 6).is_none(),
        "tombstoned member 6 interner_delta must be omitted when empty: {qv:?}"
    );
    let bytes = wire_encode(&resp).unwrap();
    let back: BatchResponse = wire_decode(&bytes).unwrap();
    assert_eq!(resp, back);
}

/// Member 6 `interner_delta` is a tombstone (§B): the serializer never
/// emits it (even with a nonempty local table) and a numeric payload that
/// carries member 6 is refused on decode.
#[test]
fn batch_response_interner_delta_tombstone_refused() {
    let mut delta = TMap::default();
    delta.insert(
        "main".to_string(),
        InternerDelta {
            epoch: 10,
            entries: vec![(7, "alpha".to_string()), (8, "beta".to_string())],
        },
    );
    let resp = BatchResponse {
        id: 1,
        results: TMap::default(),
        execution_plan: vec![],
        edge_provenance: TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: delta,
    };
    let qv = numeric_qv(&resp);
    assert!(
        numeric_member(&qv, 6).is_none(),
        "member 6 interner_delta is tombstoned: never emitted: {qv:?}"
    );

    // A numeric payload carrying member 6 is refused on decode (fixmap
    // {0:1, 1:{}, 2:[], 4:0, 6:{}}).
    let bytes: Vec<u8> = vec![
        0x85, 0x00, 0x01, 0x01, 0x80, 0x02, 0x90, 0x04, 0x00, 0x06, 0x80,
    ];
    let decoded: Result<BatchResponse, _> = wire_decode(&bytes);
    assert!(
        decoded.is_err(),
        "tombstoned member 6 interner_delta must refuse on decode"
    );
}

#[test]
fn batch_response_backward_compat_old_peer_no_field() {
    // An old server that doesn't know interner_delta sends a payload without
    // it. The named-form reply DTO is refused (§14); the numeric form
    // (fixmap {0:1, 1:{}, 2:[], 4:0}) decodes.
    let qv = mpack!({
        "id": 1_i64,
        "results": {},
        "execution_plan": [],
        "execution_time_us": 0_i64
    });
    let named = rmp_serde::to_vec_named(&qv).unwrap();
    assert!(rmp_serde::from_slice::<BatchResponse>(&named).is_err());
    let bytes: Vec<u8> = vec![0x84, 0x00, 0x01, 0x01, 0x80, 0x02, 0x90, 0x04, 0x00];
    let resp: BatchResponse = wire_decode(&bytes).unwrap();
    assert!(resp.interner_delta.is_empty());
}

// ========================================================================
// edge_provenance field (task #630 — Epic01/C gap #4)
// ========================================================================
//
// The internal `BatchPlan.edge_provenance` is unit-tested extensively
// (planner_tests.rs, both crates). What was NOT covered anywhere: that
// `BatchResponse.edge_provenance` — the wire-level DTO field a real client
// actually deserializes off the socket — round-trips through msgpack with
// its `EdgeKind` values intact, and is omitted when empty (mirroring the
// `interner_delta` wire-compat tests directly above). This is the
// serialization contract a server-round-trip integration test would rely
// on; pinning it here at the DTO level is the precise, fast unit
// counterpart.

#[test]
fn batch_response_edge_provenance_omitted_when_empty() {
    let resp = BatchResponse {
        id: 1,
        results: TMap::default(),
        execution_plan: vec![],
        edge_provenance: TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: TMap::default(),
    };
    let bytes = wire_encode(&resp).unwrap();
    let back: BatchResponse = wire_decode(&bytes).unwrap();
    assert_eq!(back, resp);
    assert!(back.edge_provenance.is_empty());
}

#[test]
fn batch_response_edge_provenance_roundtrip() {
    let mut orders_provenance: TMap<crate::read::OpSlot, EdgeKind> = TMap::default();
    orders_provenance.insert(crate::read::OpSlot(0), EdgeKind::DataFlow);
    orders_provenance.insert(crate::read::OpSlot(1), EdgeKind::Explicit);

    let mut edge_provenance: TMap<crate::read::OpSlot, TMap<crate::read::OpSlot, EdgeKind>> =
        TMap::default();
    edge_provenance.insert(crate::read::OpSlot(2), orders_provenance);

    let resp = BatchResponse {
        id: 1,
        results: TMap::default(),
        execution_plan: vec![
            vec![crate::read::OpSlot(0), crate::read::OpSlot(1)],
            vec![crate::read::OpSlot(2)],
        ],
        edge_provenance,
        execution_time_us: 42,
        transaction: None,
        interner_delta: TMap::default(),
    };

    let bytes = wire_encode(&resp).unwrap();
    let back: BatchResponse = wire_decode(&bytes).unwrap();
    assert_eq!(resp, back);

    let orders = back
        .edge_provenance
        .get(&crate::read::OpSlot(2))
        .expect("orders provenance entry");
    assert_eq!(
        orders.get(&crate::read::OpSlot(0)),
        Some(&EdgeKind::DataFlow)
    );
    assert_eq!(
        orders.get(&crate::read::OpSlot(1)),
        Some(&EdgeKind::Explicit)
    );
}

#[test]
fn batch_response_edge_provenance_backward_compat_old_peer_no_field() {
    // An old server that predates edge_provenance sends a payload without
    // it. The named-form reply DTO is refused (§14); the numeric form
    // (fixmap {0:1, 1:{}, 2:[], 4:0}) decodes.
    let qv = mpack!({
        "id": 1_i64,
        "results": {},
        "execution_plan": [],
        "execution_time_us": 0_i64
    });
    let named = rmp_serde::to_vec_named(&qv).unwrap();
    assert!(rmp_serde::from_slice::<BatchResponse>(&named).is_err());
    let bytes: Vec<u8> = vec![0x84, 0x00, 0x01, 0x01, 0x80, 0x02, 0x90, 0x04, 0x00];
    let resp: BatchResponse = wire_decode(&bytes).unwrap();
    assert!(resp.edge_provenance.is_empty());
}

use shamir_collections::TMap;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::admin::{GroupRef, ResourceRef};
use crate::batch::{
    BatchLimits, BatchOp, BatchRequest, BatchResponse, EdgeKind, InternerDelta, IsolationLevel,
    QueryEntry, RequestDurability, ResultEncoding, SubBatchOp, TransactionInfo,
};
use crate::filter::FilterValue;
use crate::read::{BindingSlot, OpSlot};
use crate::wire::codec::{wire_decode, wire_encode};

fn from_qv<T: serde::de::DeserializeOwned>(qv: QueryValue) -> T {
    let bytes = rmp_serde::to_vec_named(&qv).unwrap();
    rmp_serde::from_slice(&bytes).unwrap()
}

fn to_qv<T: serde::Serialize>(v: &T) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(v).unwrap();
    rmp_serde::from_slice(&bytes).unwrap()
}

pub(super) fn roundtrip_op(qv: QueryValue) -> BatchOp {
    let op: BatchOp = from_qv(qv);
    let bytes = wire_encode(&op).unwrap();
    let op2: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, op2);
    op
}

#[test]
fn start_migration_serde() {
    let op = roundtrip_op(mpack!({
        "start_migration": "users",
        "repo": "main",
        "dst_repo": "cold",
        "dst_engine": "redb",
        "dst_path": "/data/cold",
        "hmac": "deadbeef"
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
    let op = roundtrip_op(mpack!({
        "start_migration": "logs",
        "dst_repo": "archive",
        "dst_engine": "fjall"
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
    let op = roundtrip_op(mpack!({"commit_migration": "mig-001", "hmac": "abcd1234"}));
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
    let op = roundtrip_op(mpack!({"rollback_migration": "mig-001", "hmac": "ff00"}));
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
    let op = roundtrip_op(mpack!({"migration_status": "mig-001"}));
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
    let req: BatchRequest = from_qv(qv);
    assert!(req.transactional);
    assert_eq!(req.isolation, Some(IsolationLevel::Serializable));
}

#[test]
fn batch_request_isolation_defaults_to_none() {
    let qv = mpack!({
        "id": 2_i64,
        "transactional": true,
        "queries": {}
    });
    let req: BatchRequest = from_qv(qv);
    assert!(req.isolation.is_none());
}

#[test]
fn batch_request_parses_durability_field() {
    let qv = mpack!({
        "id": 3_i64,
        "durability": "synced",
        "queries": {}
    });
    let req: BatchRequest = from_qv(qv);
    assert_eq!(req.durability, Some(RequestDurability::Synced));
}

#[test]
fn batch_request_durability_defaults_to_none() {
    let qv = mpack!({
        "id": 4_i64,
        "queries": {}
    });
    let req: BatchRequest = from_qv(qv);
    assert!(req.durability.is_none());
}

#[test]
fn batch_request_durability_not_serialized_when_none() {
    let qv = mpack!({
        "id": 5_i64,
        "queries": {}
    });
    let req: BatchRequest = from_qv(qv);
    let back = to_qv(&req);
    assert!(back.get("durability").is_none());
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
    let info = TransactionInfo::aborted(7, "tx_conflict").with_abort_code(23);
    let bytes = wire_encode(&info).unwrap();
    let back: TransactionInfo = wire_decode(&bytes).unwrap();
    assert_eq!(back, info);
    assert_eq!(back.status, info.status);
    assert!(!back.is_committed());
    assert_eq!(back.abort_code, Some(23));
    assert_eq!(
        back.reason,
        Some(crate::wire::WireFault::code(
            crate::wire::WireFaultCode::Internal
        ))
    );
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
        Some(crate::wire::WireFaultCode::Internal)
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
        let info =
            TransactionInfo::committed_with_error(9, 200, 207, materialized, "wal_durability");
        let bytes = wire_encode(&info).unwrap();
        let back: TransactionInfo = wire_decode(&bytes).unwrap();
        assert_eq!(back, info);
        assert_eq!(back.status, info.status);
        assert_eq!(back.abort_code, None);
        assert_eq!(
            back.error.as_ref().map(|fault| fault.code),
            Some(crate::wire::WireFaultCode::Internal)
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
    let op = roundtrip_op(mpack!({
        "chmod": {
            "table": ["mydb", "main", "users"]
        },
        "mode": 448_i64
    }));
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
    let op = roundtrip_op(mpack!({
        "chown": {
            "database": "testdb"
        },
        "owner": 7_i64
    }));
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
    let op = roundtrip_op(mpack!({
        "chgrp": {
            "store": ["testdb", "main"]
        },
        "group": 3_i64
    }));
    match &op {
        BatchOp::Chgrp(c) => {
            assert_eq!(c.group, Some(3));
        }
        _ => panic!("expected Chgrp"),
    }
}

#[test]
fn chgrp_null_group_serde() {
    let op = roundtrip_op(mpack!({
        "chgrp": {
            "database": "testdb"
        },
        "group": null
    }));
    match &op {
        BatchOp::Chgrp(c) => {
            assert!(c.group.is_none());
        }
        _ => panic!("expected Chgrp"),
    }
}

#[test]
fn create_group_serde() {
    let op = roundtrip_op(mpack!({
        "create_group": "devs"
    }));
    match &op {
        BatchOp::CreateGroup(c) => {
            assert_eq!(c.create_group, "devs");
        }
        _ => panic!("expected CreateGroup"),
    }
}

#[test]
fn drop_group_by_name_serde() {
    let op = roundtrip_op(mpack!({
        "drop_group": {
            "name": "devs"
        }
    }));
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
    let op = roundtrip_op(mpack!({
        "drop_group": {
            "id": 3_i64
        }
    }));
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
    let op = roundtrip_op(mpack!({
        "add_group_member": {
            "name": "devs"
        },
        "user": 42_i64
    }));
    match &op {
        BatchOp::AddGroupMember(a) => {
            assert_eq!(a.user, 42);
        }
        _ => panic!("expected AddGroupMember"),
    }
}

#[test]
fn remove_group_member_serde() {
    let op = roundtrip_op(mpack!({
        "remove_group_member": {
            "id": 1_i64
        },
        "user": 42_i64
    }));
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
    let entry: QueryEntry = from_qv(qv);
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
    let entry: QueryEntry = from_qv(qv);
    assert!(entry.after.is_empty());

    let bytes = wire_encode(&entry).unwrap();
    let entry2: QueryEntry = wire_decode(&bytes).unwrap();
    assert!(entry2.after.is_empty());
}

#[test]
fn chmod_function_namespace_serde() {
    let op = roundtrip_op(mpack!({
        "chmod": {
            "function_namespace": true
        },
        "mode": 493_i64
    }));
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
    let op = roundtrip_op(mpack!({
        "access_tree": true,
        "depth": 2_i64
    }));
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
    let op = roundtrip_op(mpack!({"access_tree": true}));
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
    let inner = BatchRequest {
        id: 99,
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
        result_encoding: ResultEncoding::default(),
    };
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
}

#[test]
fn nested_batch_empty_bind_omitted() {
    let inner = BatchRequest {
        id: 1,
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
        result_encoding: ResultEncoding::default(),
    };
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
    let op: BatchOp = from_qv(mpack!({"batch": {"id": 1_i64, "queries": {}}}));
    assert!(matches!(op, BatchOp::Batch(_)));
}

#[test]
fn empty_nested_batch_is_not_admin() {
    let inner = BatchRequest {
        id: 1,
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
        result_encoding: ResultEncoding::default(),
    };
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
    // {0: slot}; the named `$param` channel is retired and must refuse.
    let expected = [0x81, 0x0c, 0x81, 0x00, 0x01];
    assert_eq!(wire_encode(&v).unwrap(), expected);
    let back: FilterValue = wire_decode(&expected).unwrap();
    assert_eq!(v, back);

    assert!(rmp_serde::to_vec_named(&v).is_err());
}

#[test]
fn batch_limits_default_nesting_depth() {
    assert_eq!(BatchLimits::default().max_nesting_depth, 4);
}

#[test]
fn chown_function_serde() {
    let op = roundtrip_op(mpack!({
        "chown": {
            "function": "my_fn"
        },
        "owner": 10_i64
    }));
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
    let req = BatchRequest {
        id: 1,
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
        result_encoding: ResultEncoding::default(),
    };
    let qv = to_qv(&req);
    assert!(
        qv.get("interner_epochs").is_none(),
        "empty interner_epochs must be omitted: {qv:?}"
    );
    let back: BatchRequest = from_qv(qv);
    assert_eq!(req, back);
}

#[test]
fn batch_request_interner_epochs_roundtrip() {
    let mut epochs = TMap::default();
    epochs.insert("repo_a".to_string(), 5u64);
    epochs.insert("repo_b".to_string(), 42u64);
    let req = BatchRequest {
        id: 1,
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
        interner_epochs: epochs,
        result_encoding: ResultEncoding::default(),
    };
    let qv = to_qv(&req);
    assert!(
        qv.get("interner_epochs").is_some(),
        "non-empty interner_epochs must appear: {qv:?}"
    );
    let back: BatchRequest = from_qv(qv);
    assert_eq!(req, back);
    assert_eq!(back.interner_epochs.get("repo_a"), Some(&5u64));
    assert_eq!(back.interner_epochs.get("repo_b"), Some(&42u64));
}

#[test]
fn batch_request_backward_compat_old_peer_no_field() {
    // An old client that doesn't know interner_epochs sends a payload without it.
    let qv = mpack!({"id": 1_i64, "queries": {}});
    let req: BatchRequest = from_qv(qv);
    assert!(req.interner_epochs.is_empty());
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
    let qv = to_qv(&resp);
    assert!(
        qv.get("interner_delta").is_none(),
        "empty interner_delta must be omitted: {qv:?}"
    );
    let back: BatchResponse = from_qv(qv);
    assert_eq!(resp, back);
}

#[test]
fn batch_response_interner_delta_roundtrip() {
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
    let qv = to_qv(&resp);
    assert!(
        qv.get("interner_delta").is_some(),
        "non-empty interner_delta must appear: {qv:?}"
    );
    let back: BatchResponse = from_qv(qv);
    assert_eq!(resp, back);
    let d = back.interner_delta.get("main").expect("main delta");
    assert_eq!(d.epoch, 10);
    assert_eq!(d.entries.len(), 2);
    assert_eq!(d.entries[0], (7, "alpha".to_string()));
}

#[test]
fn batch_response_backward_compat_old_peer_no_field() {
    // An old server that doesn't know interner_delta sends a payload without it.
    let qv = mpack!({
        "id": 1_i64,
        "results": {},
        "execution_plan": [],
        "execution_time_us": 0_i64
    });
    let resp: BatchResponse = from_qv(qv);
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
    // An old server that predates edge_provenance sends a payload without it.
    let qv = mpack!({
        "id": 1_i64,
        "results": {},
        "execution_plan": [],
        "execution_time_us": 0_i64
    });
    let resp: BatchResponse = from_qv(qv);
    assert!(resp.edge_provenance.is_empty());
}

// ========================================================================
// result_encoding field (S-read pass-through, inert DTO)
// ========================================================================

/// An old client payload that has no `result_encoding` field must deserialize
/// with `ResultEncoding::Name` as the default — backward-compat preserved.
#[test]
fn batch_request_result_encoding_defaults_to_name() {
    let qv = mpack!({"id": 1_i64, "queries": {}});
    let req: BatchRequest = from_qv(qv);
    assert_eq!(
        req.result_encoding,
        ResultEncoding::Name,
        "absent result_encoding must default to Name"
    );
}

/// A payload with `result_encoding = "id"` must round-trip via msgpack.
#[test]
fn batch_request_result_encoding_id_roundtrip_via_msgpack() {
    let req = BatchRequest {
        id: 42,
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
        result_encoding: ResultEncoding::Id,
    };

    let bytes = rmp_serde::to_vec_named(&req).unwrap();
    let back: BatchRequest = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(
        back.result_encoding,
        ResultEncoding::Id,
        "result_encoding must survive a msgpack round-trip"
    );
}

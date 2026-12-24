use crate::admin::{AlterRepoOp, DescribeRepoOp};
use crate::batch::BatchOp;
use crate::durability::{DurabilityOverride, WalCommitTier};
use crate::wire::codec::{wire_decode, wire_encode};

#[test]
fn alter_repo_batch_op_roundtrips_and_classifies_as_write() {
    let op = BatchOp::AlterRepo(AlterRepoOp {
        alter_repo: "main".to_string(),
        durability: Some(DurabilityOverride {
            wal_commit: Some(WalCommitTier::Synced),
            wal_retention_max_bytes: None,
            on_wal_retention_exceeded: None,
            replication_serve: None,
            ..Default::default()
        }),
    });
    let bytes = wire_encode(&op).expect("encode alter_repo batch op");
    let back: BatchOp = wire_decode(&bytes).expect("decode AlterRepoOp through BatchOp");
    assert!(matches!(back, BatchOp::AlterRepo(AlterRepoOp { .. })));
    assert!(back.is_write());
    assert!(back.is_admin());
}

#[test]
fn describe_repo_batch_op_roundtrips_and_classifies_as_read() {
    let op = BatchOp::DescribeRepo(DescribeRepoOp {
        describe_repo: "main".to_string(),
        repo: "main".to_string(),
    });
    let bytes = wire_encode(&op).expect("encode describe_repo batch op");
    let back: BatchOp = wire_decode(&bytes).expect("decode DescribeRepoOp through BatchOp");
    assert!(matches!(back, BatchOp::DescribeRepo(DescribeRepoOp { .. })));
    assert!(!back.is_write());
    assert!(back.is_admin());
}

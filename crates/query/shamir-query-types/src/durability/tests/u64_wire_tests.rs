use super::super::DurabilityOverride;
use core::num::NonZeroU64;

#[test]
fn override_u64_roundtrips_messagepack_and_query_value_big() {
    let expected = NonZeroU64::new(u64::MAX).unwrap();
    let value = DurabilityOverride {
        wal_retention_max_bytes: Some(expected),
        ..Default::default()
    };
    // Numeric wire round-trip: u64::MAX survives losslessly (the named
    // string encoding is retired).
    let bytes = crate::wire::codec::wire_encode(&value).unwrap();
    let decoded: DurabilityOverride = crate::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(decoded, value);

    let alter = crate::admin::AlterRepoOp {
        alter_repo: "main".to_string(),
        durability: Some(value),
    };
    let op = crate::batch::BatchOp::AlterRepo(alter);
    let op_bytes = crate::wire::codec::wire_encode(&op).unwrap();
    let decoded_op: crate::batch::BatchOp = crate::wire::codec::wire_decode(&op_bytes).unwrap();
    assert!(matches!(decoded_op, crate::batch::BatchOp::AlterRepo(_)));
    let crate::batch::BatchOp::AlterRepo(decoded_op) = decoded_op else {
        panic!("expected AlterRepo operation");
    };
    assert_eq!(
        decoded_op.durability.unwrap().wal_retention_max_bytes,
        Some(expected)
    );
}

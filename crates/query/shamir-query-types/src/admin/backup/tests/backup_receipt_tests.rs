//! Named serde round-trips for the backup receipts; the numeric wire
//! members are the declaration ordinals through the codec's `IndexedKeys`
//! encoder (same rule as the export receipts), so a named round-trip pins
//! the declaration order the numeric view depends on.

#[test]
fn backup_receipts_round_trip_named_payloads() {
    let started = crate::admin::BackupStartReceipt {
        backup_id: "ob-1".to_string(),
        destination: "D:/backup-root".to_string(),
    };
    let encoded = rmp_serde::to_vec_named(&started).expect("encode start receipt");
    let decoded: crate::admin::BackupStartReceipt =
        rmp_serde::from_slice(&encoded).expect("decode start receipt");
    assert_eq!(decoded, started);

    let running = crate::admin::BackupStatusReceipt {
        backup_id: Some("ob-1".to_string()),
        running: true,
    };
    let encoded = rmp_serde::to_vec_named(&running).expect("encode running status");
    let decoded: crate::admin::BackupStatusReceipt =
        rmp_serde::from_slice(&encoded).expect("decode running status");
    assert_eq!(decoded, running);

    let idle = crate::admin::BackupStatusReceipt {
        backup_id: None,
        running: false,
    };
    let encoded = rmp_serde::to_vec_named(&idle).expect("encode idle status");
    let decoded: crate::admin::BackupStatusReceipt =
        rmp_serde::from_slice(&encoded).expect("decode idle status");
    assert_eq!(decoded, idle);

    let cancelled = crate::admin::BackupCancelReceipt { cancelled: true };
    let encoded = rmp_serde::to_vec_named(&cancelled).expect("encode cancel receipt");
    let decoded: crate::admin::BackupCancelReceipt =
        rmp_serde::from_slice(&encoded).expect("decode cancel receipt");
    assert_eq!(decoded, cancelled);
}

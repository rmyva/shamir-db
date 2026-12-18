use crate::admin::{CancelExportOp, ExportStatusOp, StartExportOp};
use crate::batch::BatchOp;
use crate::hmac::{canonical_batch_op, hmac_policy, HmacPolicy};

#[test]
fn online_export_ops_are_not_hmac_gated() {
    // R3 2b: the online logical-export ops follow the online-backup
    // policy — NotGated (nothing destructive; superuser-only admin
    // classification at the handler), and no canonical v2 arm, so the
    // canonical encoder rejects them as unsupported. Built from the typed
    // request DTOs (the named JSON surface is removed).
    for op in [
        BatchOp::StartExport(StartExportOp {
            start_export: true,
            database: "appdb".to_string(),
            repo: None,
            table: None,
            schema_only: false,
            include_artifacts: false,
        }),
        BatchOp::ExportStatus(ExportStatusOp {
            export_status: true,
        }),
        BatchOp::CancelExport(CancelExportOp {
            cancel_export: true,
        }),
    ] {
        assert_eq!(hmac_policy(&op), HmacPolicy::NotGated);
        assert!(matches!(
            canonical_batch_op("", &op),
            Err(crate::hmac::CanonicalOpError::UnsupportedOperation)
        ));
    }
}

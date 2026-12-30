use crate::admin::observe::{ReadAuditReq, ReadLogReq, ServerMetricsReq};
use crate::batch::BatchOp;
use crate::hmac::{canonical_batch_op, hmac_policy, CanonicalOpError, HmacPolicy};

/// Reading the server's log, audit log or metrics destroys nothing, so no
/// confirmation tag is asked for and there are no bytes to sign.
#[test]
fn reading_the_server_needs_no_confirmation() {
    for operation in [
        BatchOp::ReadLog(ReadLogReq::default()),
        BatchOp::ReadAudit(ReadAuditReq::default()),
        BatchOp::ServerMetrics(ServerMetricsReq::default()),
    ] {
        assert_eq!(hmac_policy(&operation), HmacPolicy::NotGated);
        assert!(matches!(
            canonical_batch_op("", &operation),
            Err(CanonicalOpError::UnsupportedOperation)
        ));
    }
}

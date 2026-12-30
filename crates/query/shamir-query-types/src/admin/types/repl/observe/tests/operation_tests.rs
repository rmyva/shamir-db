//! How the three operations are classified: they read, they are for
//! administrators, and they belong to no table and no schema migration.

use crate::admin::observe::{ReadAuditReq, ReadLogReq, ServerMetricsReq};
use crate::admin::types::schema_migration::{SchemaMigrationError, SchemaMigrationOp};
use crate::batch::BatchOp;
use crate::wire::codec::{wire_decode, wire_encode};

fn operations() -> [(BatchOp, u8, &'static str); 3] {
    [
        (
            BatchOp::ReadLog(ReadLogReq::default()),
            95,
            "admin:read_log",
        ),
        (
            BatchOp::ReadAudit(ReadAuditReq::default()),
            96,
            "admin:read_audit",
        ),
        (
            BatchOp::ServerMetrics(ServerMetricsReq::default()),
            97,
            "admin:server_metrics",
        ),
    ]
}

#[test]
fn each_operation_has_its_number() {
    for (operation, number, _) in operations() {
        let bytes = wire_encode(&operation).unwrap();
        assert_eq!(bytes, [0x81, number, 0x80]);
        assert_eq!(wire_decode::<BatchOp>(&bytes).unwrap(), operation);
    }
}

/// The administrators' gate of the server asks `is_admin`, a replica refuses
/// what `is_write`.
#[test]
fn each_operation_is_an_administrative_read_outside_of_every_table() {
    for (operation, _, name) in operations() {
        assert!(operation.is_admin(), "{name}");
        assert!(!operation.is_write(), "{name}");
        assert_eq!(operation.required_access("main"), None, "{name}");
        assert!(operation.table_ref().is_none(), "{name}");
        assert_eq!(operation.activity_name(), name);
    }
}

#[test]
fn a_schema_migration_takes_none_of_them() {
    for (operation, _, name) in operations() {
        let refused = SchemaMigrationOp::try_from(operation);
        assert!(
            matches!(refused, Err(SchemaMigrationError::UnsupportedOperation(_))),
            "{name}"
        );
    }
}

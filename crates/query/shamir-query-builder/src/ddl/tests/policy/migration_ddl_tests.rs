//! Tests for Migration DDL: start / commit / rollback / status.

use crate::batch::IntoBatchOp;
use crate::ddl;

use crate::ddl::tests::helpers::{expect_variant, roundtrip};

// ============================================================================
// Migration DDL
// ============================================================================

#[test]
fn start_migration_wire() {
    let op = ddl::start_migration("users", "cold", "redb")
        .dst_path("/data/cold")
        .hmac("deadbeef")
        .build()
        .unwrap();
    let m = expect_variant!(roundtrip(&op), StartMigration);
    assert_eq!(m.start_migration, "users");
    assert_eq!(m.repo, "main");
    assert_eq!(m.dst_repo, "cold");
    assert_eq!(m.dst_engine, "redb");
    assert_eq!(m.dst_path.as_deref(), Some("/data/cold"));
    assert_eq!(m.hmac.as_deref(), Some("deadbeef"));
    assert!(op.is_admin());
}

#[test]
fn start_migration_minimal() {
    let op = ddl::start_migration("logs", "archive", "fjall")
        .hmac("cafe")
        .build()
        .unwrap();
    let m = expect_variant!(roundtrip(&op), StartMigration);
    assert_eq!(m.start_migration, "logs");
    assert_eq!(m.repo, "main");
    assert_eq!(m.dst_repo, "archive");
    assert_eq!(m.dst_engine, "fjall");
    assert_eq!(m.dst_path, None);
    assert_eq!(m.hmac.as_deref(), Some("cafe"));
}

#[test]
fn commit_migration_wire() {
    let op = ddl::commit_migration("mig-001")
        .hmac("abcd1234")
        .build()
        .unwrap();
    let m = expect_variant!(roundtrip(&op), CommitMigration);
    assert_eq!(m.commit_migration, "mig-001");
    assert_eq!(m.hmac.as_deref(), Some("abcd1234"));
}

#[test]
fn rollback_migration_wire() {
    let op = ddl::rollback_migration("mig-001")
        .hmac("ff00")
        .build()
        .unwrap();
    let m = expect_variant!(roundtrip(&op), RollbackMigration);
    assert_eq!(m.rollback_migration, "mig-001");
    assert_eq!(m.hmac.as_deref(), Some("ff00"));
}

#[test]
fn migration_status_wire() {
    let op = ddl::migration_status("mig-001");
    let m = expect_variant!(roundtrip(&op), MigrationStatus);
    assert_eq!(m.migration_status, "mig-001");
    assert!(op.is_admin());
}

// ============================================================================
// Online backup (R2a step 3a) — node-local superuser-only admin ops
// ============================================================================

#[test]
fn start_backup_wire() {
    let op = ddl::start_backup("/backups/snap-1");
    let b = expect_variant!(roundtrip(&op), StartBackup);
    assert!(b.start_backup);
    assert_eq!(b.to, "/backups/snap-1");
    assert!(op.is_admin());
    assert!(op.is_write());
}

#[test]
fn backup_status_wire() {
    let op = ddl::backup_status();
    let b = expect_variant!(roundtrip(&op), BackupStatus);
    assert!(b.backup_status);
    assert!(op.is_admin());
    assert!(!op.is_write());
}

#[test]
fn cancel_backup_wire() {
    let op = ddl::cancel_backup();
    let b = expect_variant!(roundtrip(&op), CancelBackup);
    assert!(b.cancel_backup);
    assert!(op.is_admin());
    assert!(op.is_write());
}

// ============================================================================
// Online logical-dump export (R3 step 2b) — node-local superuser-only
// admin ops, no operator-supplied output path on the wire
// ============================================================================

#[test]
fn start_export_wire() {
    let op = ddl::start_export("appdb")
        .repo("main")
        .table("users")
        .schema_only(false)
        .include_artifacts(false)
        .build();
    let e = expect_variant!(roundtrip(&op), StartExport);
    assert!(e.start_export);
    assert_eq!(e.database, "appdb");
    assert_eq!(e.repo.as_deref(), Some("main"));
    assert_eq!(e.table.as_deref(), Some("users"));
    assert!(!e.schema_only);
    assert!(!e.include_artifacts);
    assert!(op.is_admin());
    assert!(op.is_write());
}

#[test]
fn start_export_minimal_defaults_false() {
    let op = ddl::start_export("appdb").repo("main").build();
    let e = expect_variant!(roundtrip(&op), StartExport);
    assert!(e.start_export);
    assert_eq!(e.database, "appdb");
    assert_eq!(e.repo.as_deref(), Some("main"));
    assert_eq!(e.table, None);
    assert!(!e.schema_only);
    assert!(!e.include_artifacts);
    assert!(op.is_admin());
    assert!(op.is_write());
}

#[test]
fn start_export_table_without_repo_wire_shape() {
    // Table without repo still round-trips on the wire (the builder is
    // infallible, mirroring StartMigration). No scope check enforces the
    // repo/table pairing in this phase — the online job is disabled.
    let op = ddl::start_export("appdb").table("users").build();
    let e = expect_variant!(roundtrip(&op), StartExport);
    assert_eq!(e.repo, None);
    assert_eq!(e.table.as_deref(), Some("users"));
    assert!(e.start_export);
    assert_eq!(e.database, "appdb");
}

#[test]
fn export_status_wire() {
    let op = ddl::export_status();
    let e = expect_variant!(roundtrip(&op), ExportStatus);
    assert!(e.export_status);
    assert!(op.is_admin());
    assert!(!op.is_write());
}

#[test]
fn cancel_export_wire() {
    let op = ddl::cancel_export();
    let e = expect_variant!(roundtrip(&op), CancelExport);
    assert!(e.cancel_export);
    assert!(op.is_admin());
    assert!(op.is_write());
}

#[test]
fn start_export_into_batch_op() {
    // The infallible builder is accepted directly by `Batch::op` via
    // `IntoBatchOp` (no required field, so no `try_op` gating needed).
    let op = ddl::start_export("appdb").into_batch_op();
    assert!(op.is_admin());
    assert!(op.is_write());
}

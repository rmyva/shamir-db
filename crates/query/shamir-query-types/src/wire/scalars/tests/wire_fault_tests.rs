use crate::read::{OpSlot, OutputSlot};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::scalars::wire_fault::{field_fault, nesting_limit_in, WireFault, WireFaultCode};

#[test]
fn nesting_limit_is_read_from_the_marker_only() {
    assert_eq!(nesting_limit_in("x exceeds the nesting limit 64"), Some(64));
    assert_eq!(
        nesting_limit_in("Query 'nesting limit 9': nesting limit 10, then more"),
        Some(10)
    );
    assert_eq!(nesting_limit_in("nesting limit "), None);
    assert_eq!(nesting_limit_in("depth exceeds 64"), None);
}

#[test]
fn member_ten_leaf_faults_are_exact_bounded_and_non_recursive() {
    let mut fault = WireFault::code(WireFaultCode::Internal);
    fault.faults = Some(vec![WireFault::code(WireFaultCode::Validation)]);
    let expected = [0x82, 0x00, 0x0a, 0x0a, 0x91, 0x81, 0x00, 0x06];
    assert_eq!(wire_encode(&fault).unwrap(), expected);
    assert_eq!(wire_decode::<WireFault>(&expected).unwrap(), fault);
    let too_many = {
        let mut x = WireFault::code(WireFaultCode::Internal);
        x.faults = Some(vec![WireFault::code(WireFaultCode::Validation); 33]);
        x
    };
    assert!(wire_encode(&too_many).is_err());
    let mut many_bytes = vec![0x82, 0x00, 0x0a, 0x0a, 0xdc, 0x00, 0x21];
    for _ in 0..33 {
        many_bytes.extend_from_slice(&[0x81, 0x00, 0x06]);
    }
    assert!(wire_decode::<WireFault>(&many_bytes).is_err());
    let nested = [
        0x82, 0x00, 0x0a, 0x0a, 0x91, 0x82, 0x00, 0x06, 0x0a, 0x91, 0x81, 0x00, 0x0a,
    ];
    assert!(wire_decode::<WireFault>(&nested).is_err());
    let unknown_code_nested = [
        0x82, 0x00, 0x0a, 0x0a, 0x91, 0x82, 0x00, 0xcc, 0xfe, 0x0a, 0x91, 0x81, 0x00, 0x06,
    ];
    assert!(wire_decode::<WireFault>(&unknown_code_nested).is_err());
}

#[test]
fn member_ten_and_fault_maps_refuse_invalid_forms() {
    for bytes in [
        &b"\x81\x00\xa1x"[..],
        &[0x81, 0x00, 0xd0, 0x00][..],
        &[0x81, 0xd0, 0x00, 0x0a][..],
        &[0x81, 0xd0, 0x01, 0x0a][..],
        &[0x82, 0x00, 0x0a, 0x0a, 0x91, 0x81, 0xd0, 0x00, 0x0a][..],
        &[0x81, 0xa1, b'x', 0x0a][..],
        &[0x82, 0x00, 0x0a, 0x00, 0x01, 0xc0][..],
        &[0x82, 0x00, 0x0a, 0x00, 0x0e, 0xc0][..],
        &[0x82, 0x00, 0x0a, 0x00, 0x00, 0x06][..],
        &[0x81, 0x00, 0x0a, 0x00][..],
        &[0x82, 0x00, 0x0a, 0x0a, 0x90][..],
    ] {
        assert!(wire_decode::<WireFault>(bytes).is_err(), "{bytes:02x?}");
    }
}

#[test]
fn unknown_codes_and_optional_members_round_trip_at_both_fault_levels() {
    let bytes = [0x82, 0x00, 0xcd, 0xff, 0xff, 0x0b, 0x01];
    let fault = wire_decode::<WireFault>(&bytes).unwrap();
    assert_eq!(fault.code, WireFaultCode::Internal);
    assert_eq!(fault.number(), 65535);
    assert_eq!(fault.readable_label(), "unknown_fault(65535)");
    assert_eq!(wire_encode(&fault).unwrap(), [0x81, 0x00, 0xcd, 0xff, 0xff]);
    assert_eq!(
        wire_decode::<WireFault>(&wire_encode(&fault).unwrap()).unwrap(),
        fault
    );
}

#[test]
fn a_nested_unknown_leaf_code_is_preserved_losslessly() {
    let bytes = [0x82, 0x00, 0x0a, 0x0a, 0x91, 0x81, 0x00, 0xcc, 0xfe];
    let fault = wire_decode::<WireFault>(&bytes).unwrap();
    let leaf = &fault.faults.as_ref().unwrap()[0];
    assert_eq!(leaf.number(), 254);
    assert_eq!(leaf.code, WireFaultCode::Internal);
    assert_eq!(leaf.readable_label(), "unknown_fault(254)");
    assert_eq!(wire_encode(&fault).unwrap(), bytes);
}

#[test]
fn unknown_wirefault_code_does_not_weaken_known_member_validation() {
    let malformed_known_member = [0x82, 0x00, 0xcd, 0xff, 0xff, 0x02, 0xc0];
    assert!(wire_decode::<WireFault>(&malformed_known_member).is_err());
    let future_optional = [0x82, 0x00, 0x0a, 0x0b, 0x82, 0x01, 0x91, 0x01];
    assert_eq!(
        wire_decode::<WireFault>(&future_optional).unwrap(),
        WireFault::code(WireFaultCode::Internal)
    );
}

#[test]
fn an_unregistered_fault_number_stays_lossless_without_widening_the_code_lookup() {
    let fault = wire_decode::<WireFault>(&[0x81, 0x00, 0xcd, 0xff, 0xff]).unwrap();
    assert_eq!(fault.number(), 65535);
    assert_eq!(fault.code, WireFaultCode::Internal);
    assert_eq!(fault.readable_label(), "unknown_fault(65535)");
    assert_eq!(WireFaultCode::from_number(65535), None);
}

#[test]
fn the_registered_fault_code_lookup_remains_closed() {
    assert!(wire_decode::<WireFaultCode>(&[0xcd, 0xff, 0xff]).is_err());
    assert_eq!(WireFaultCode::from_number(65535), None);
    assert_eq!(WireFaultCode::from_number(22), None);
    assert_eq!(WireFaultCode::from_number(51), None);
    assert_eq!(WireFaultCode::from_number(52), None);
    assert_eq!(WireFaultCode::from_number(53), None);
    assert_eq!(WireFaultCode::all().count(), 110);
}

#[test]
fn field_fault_refuses_empty_or_zero_paths() {
    assert!(field_fault(WireFaultCode::Validation, 7, vec![]).is_err());
    assert!(field_fault(WireFaultCode::Validation, 7, vec![1, 0, 2]).is_err());
    assert_eq!(
        field_fault(WireFaultCode::Validation, 7, vec![1, 2])
            .unwrap()
            .path
            .unwrap()
            .segments()
            .len(),
        2
    );
}

/// Every code: number <-> label <-> serde round trip. The full table pins
/// the whole namespace, not only the new rows, so renumbering any existing
/// code fails here (FK1 §15: never renumber).
#[test]
fn every_code_round_trips_number_label_and_serde() {
    const TABLE: &[(u64, &str, WireFaultCode)] = &[
        (0, "invalid_request", WireFaultCode::InvalidRequest),
        (1, "unknown_field_id", WireFaultCode::UnknownFieldId),
        (2, "dictionary_mismatch", WireFaultCode::DictionaryMismatch),
        (3, "access_denied", WireFaultCode::AccessDenied),
        (
            4,
            "interner_quota_exceeded",
            WireFaultCode::InternerQuotaExceeded,
        ),
        (5, "bad_slot", WireFaultCode::BadSlot),
        (6, "validation", WireFaultCode::Validation),
        (7, "unique_violation", WireFaultCode::UniqueViolation),
        (8, "fk_violation", WireFaultCode::FkViolation),
        (
            9,
            "unsupported_operation",
            WireFaultCode::UnsupportedOperation,
        ),
        (10, "internal", WireFaultCode::Internal),
        (11, "conflicting_binding", WireFaultCode::ConflictingBinding),
        (12, "missing_binding", WireFaultCode::MissingBinding),
        (13, "ambiguous_output", WireFaultCode::AmbiguousOutput),
        (14, "wal_durability", WireFaultCode::WalDurability),
        (15, "tx_conflict", WireFaultCode::TxConflict),
        (16, "version_conflict", WireFaultCode::VersionConflict),
        (17, "wal_requires_reopen", WireFaultCode::WalRequiresReopen),
        (18, "wal_outcome_unknown", WireFaultCode::WalOutcomeUnknown),
        (
            19,
            "wal_retention_exceeded",
            WireFaultCode::WalRetentionExceeded,
        ),
        (
            20,
            "commit_admission_refused",
            WireFaultCode::CommitAdmissionRefused,
        ),
        (21, "cancelled", WireFaultCode::Cancelled),
        (
            23,
            "call_in_tx_not_supported",
            WireFaultCode::CallInTxNotSupported,
        ),
        (24, "unbound_param", WireFaultCode::UnboundParam),
        (25, "tx_expired", WireFaultCode::TxExpired),
        (26, "skip_aborted", WireFaultCode::SkipAborted),
        (27, "as_of_future_version", WireFaultCode::AsOfFutureVersion),
        (
            28,
            "as_of_reopen_required",
            WireFaultCode::AsOfReopenRequired,
        ),
        (
            29,
            "visibility_future_version",
            WireFaultCode::VisibilityFutureVersion,
        ),
        (
            30,
            "visibility_wait_invalid",
            WireFaultCode::VisibilityWaitInvalid,
        ),
        (
            31,
            "write_committed_visibility_pending",
            WireFaultCode::WriteCommittedVisibilityPending,
        ),
        (32, "resync_required", WireFaultCode::ResyncRequired),
        (
            34 - 1,
            "as_of_visibility_timeout",
            WireFaultCode::AsOfVisibilityTimeout,
        ),
        (34, "cursor_expired", WireFaultCode::CursorExpired),
        (
            35,
            "cursor_limit_exceeded",
            WireFaultCode::CursorLimitExceeded,
        ),
        (
            36,
            "cursor_page_too_large",
            WireFaultCode::CursorPageTooLarge,
        ),
        (
            37,
            "cursor_temporal_not_supported",
            WireFaultCode::CursorTemporalNotSupported,
        ),
        (38, "unknown_db", WireFaultCode::UnknownDb),
        (39, "unknown_repo", WireFaultCode::UnknownRepo),
        (40, "unknown_table", WireFaultCode::UnknownTable),
        (41, "cursor_not_found", WireFaultCode::CursorNotFound),
        (42, "not_found", WireFaultCode::NotFound),
        (43, "exists", WireFaultCode::AlreadyExists),
        (44, "still_referenced", WireFaultCode::StillReferenced),
        (
            45,
            "online_export_not_found",
            WireFaultCode::OnlineExportNotFound,
        ),
        (
            46,
            "online_export_unavailable",
            WireFaultCode::OnlineExportUnavailable,
        ),
        (
            47,
            "online_export_already_running",
            WireFaultCode::OnlineExportAlreadyRunning,
        ),
        (
            48,
            "online_export_scope_unavailable",
            WireFaultCode::OnlineExportScopeUnavailable,
        ),
        (
            49,
            "backup_already_running",
            WireFaultCode::BackupAlreadyRunning,
        ),
        (50, "backup_unavailable", WireFaultCode::BackupUnavailable),
        (
            54,
            "replication_destination_bound",
            WireFaultCode::ReplicationDestinationBound,
        ),
        (
            55,
            "replication_destination_quarantined",
            WireFaultCode::ReplicationDestinationQuarantined,
        ),
        (
            56,
            "pending_creation_barrier",
            WireFaultCode::PendingCreationBarrier,
        ),
        (
            57,
            "index_drain_in_progress",
            WireFaultCode::IndexDrainInProgress,
        ),
        (
            58,
            "server_shutting_down",
            WireFaultCode::ServerShuttingDown,
        ),
        (59, "result_too_large", WireFaultCode::ResultTooLarge),
        (
            60,
            "schema_migration_in_progress",
            WireFaultCode::SchemaMigrationInProgress,
        ),
        (
            61,
            "schema_migration_in_doubt",
            WireFaultCode::SchemaMigrationInDoubt,
        ),
        (
            62,
            "schema_migration_checksum_mismatch",
            WireFaultCode::SchemaMigrationChecksumMismatch,
        ),
        (
            63,
            "schema_migration_gap",
            WireFaultCode::SchemaMigrationGap,
        ),
        (
            64,
            "schema_migration_predecessor_mismatch",
            WireFaultCode::SchemaMigrationPredecessorMismatch,
        ),
        (
            65,
            "schema_migration_follower_read_only",
            WireFaultCode::SchemaMigrationFollowerReadOnly,
        ),
        (
            66,
            "schema_migration_durability_unavailable",
            WireFaultCode::SchemaMigrationDurabilityUnavailable,
        ),
        (
            67,
            "schema_migration_postcondition_failed",
            WireFaultCode::SchemaMigrationPostconditionFailed,
        ),
        (
            68,
            "schema_migration_identity_mismatch",
            WireFaultCode::SchemaMigrationIdentityMismatch,
        ),
        (
            69,
            "schema_migration_operation_deferred",
            WireFaultCode::SchemaMigrationOperationDeferred,
        ),
        (70, "server_busy", WireFaultCode::ServerBusy),
        (71, "user_exists", WireFaultCode::UserExists),
        (72, "tx_not_found", WireFaultCode::TxNotFound),
        (73, "tx_too_large", WireFaultCode::TxTooLarge),
        (74, "tx_handle_conflict", WireFaultCode::TxHandleConflict),
        (75, "timeout", WireFaultCode::Timeout),
        (76, "lock_timeout", WireFaultCode::LockTimeout),
        (77, "read_only_replica", WireFaultCode::ReadOnlyReplica),
        (
            78,
            "online_backup_follower_read_only",
            WireFaultCode::OnlineBackupFollowerReadOnly,
        ),
        (79, "permission_denied", WireFaultCode::PermissionDenied),
        (80, "hmac_required", WireFaultCode::HmacRequired),
        (81, "hmac_mismatch", WireFaultCode::HmacMismatch),
        (82, "invalid_owner", WireFaultCode::InvalidOwner),
        (
            83,
            "backup_invalid_destination",
            WireFaultCode::BackupInvalidDestination,
        ),
        (84, "backup_io_error", WireFaultCode::BackupIoError),
        (85, "nesting_too_deep", WireFaultCode::NestingTooDeep),
        (86, "missing_required", WireFaultCode::MissingRequired),
        (87, "type_mismatch", WireFaultCode::TypeMismatch),
        (88, "out_of_range", WireFaultCode::OutOfRange),
        (89, "not_in_enum", WireFaultCode::NotInEnum),
        (90, "wrong_length", WireFaultCode::WrongLength),
        (91, "too_short", WireFaultCode::TooShort),
        (92, "too_long", WireFaultCode::TooLong),
        (93, "null_not_allowed", WireFaultCode::NullNotAllowed),
        (94, "bad_format", WireFaultCode::BadFormat),
        (95, "compare_violation", WireFaultCode::CompareViolation),
        (96, "fk_requires_index", WireFaultCode::FkRequiresIndex),
        (
            97,
            "unique_requires_index",
            WireFaultCode::UniqueRequiresIndex,
        ),
        (98, "rename_index_failed", WireFaultCode::RenameIndexFailed),
        (
            99,
            "cross_family_collision",
            WireFaultCode::CrossFamilyCollision,
        ),
        (
            100,
            "repository_replaced",
            WireFaultCode::RepositoryReplaced,
        ),
        (
            101,
            "gateway_op_disallowed",
            WireFaultCode::GatewayOpDisallowed,
        ),
        (102, "invalid_username", WireFaultCode::InvalidUsername),
        (103, "tx_already_open", WireFaultCode::TxAlreadyOpen),
        (104, "tx_wrong_db", WireFaultCode::TxWrongDb),
        (105, "tx_wrong_repo", WireFaultCode::TxWrongRepo),
        (106, "unknown_repo_scope", WireFaultCode::UnknownRepoScope),
        (
            107,
            "buffer_config_no_effect",
            WireFaultCode::BufferConfigNoEffect,
        ),
        (108, "cursor_id_conflict", WireFaultCode::CursorIdConflict),
        (
            109,
            "unsupported_query_version",
            WireFaultCode::UnsupportedQueryVersion,
        ),
        (
            110,
            "transaction_aborted",
            WireFaultCode::TransactionAborted,
        ),
        (111, "tx_rollback_only", WireFaultCode::TxRollbackOnly),
        (
            112,
            "as_of_below_history_floor",
            WireFaultCode::AsOfBelowHistoryFloor,
        ),
        (
            113,
            "table_rename_in_progress",
            WireFaultCode::TableRenameInProgress,
        ),
    ];
    for &(n, label, code) in TABLE {
        assert_eq!(code as u64, n, "code {label}");
        assert_eq!(code.label(), label);
        assert_eq!(WireFaultCode::from_label(label), Some(code));
        assert_eq!(WireFaultCode::from_number(n), Some(code));
        // AmbiguousOutput must carry op trace + column (validated on both
        // directions); every other bare code encodes as the one-entry map.
        let (fault, expected) = if code == WireFaultCode::AmbiguousOutput {
            let mut fault = WireFault::code(code);
            fault.op_trace = Some(vec![OpSlot(0)]);
            fault.column = Some(OutputSlot(0));
            let bytes = vec![0x83, 0x00, 0x0d, 0x04, 0x91, 0x00, 0x06, 0x00];
            (fault, bytes)
        } else {
            (WireFault::code(code), vec![0x81, 0x00, n as u8])
        };
        let bytes = wire_encode(&fault).unwrap();
        assert_eq!(bytes, expected, "encoding {label}");
        assert_eq!(wire_decode::<WireFault>(&bytes).unwrap(), fault);
    }
    // Retired numbers (FK1 §15: never reused) and the first unassigned
    // code name nothing.
    for retired in [22u64, 51, 52, 53] {
        assert_eq!(WireFaultCode::from_number(retired), None);
        let fault = wire_decode::<WireFault>(&[0x81, 0x00, retired as u8]).unwrap();
        assert_eq!(fault.number(), retired);
        assert_eq!(fault.code, WireFaultCode::Internal);
    }
    assert_eq!(WireFaultCode::all().count(), TABLE.len());
}

/// The retired table-migration numbers classify nothing (FK1 §15: an
/// unknown code reads as unregistered, never as a named code).
#[test]
fn retired_migration_codes_name_no_code() {
    for n in [22u64, 51, 52, 53] {
        assert_eq!(WireFaultCode::from_number(n), None, "code {n}");
        let fault = wire_decode::<WireFault>(&[0x81, 0x00, n as u8]).unwrap();
        assert_eq!(fault.number(), n, "code {n}");
        assert_eq!(fault.code, WireFaultCode::Internal, "code {n}");
    }
    assert_eq!(WireFaultCode::from_label("table_migrating"), None);
    assert_eq!(
        WireFaultCode::from_label("migration_restart_required"),
        None
    );
    assert_eq!(WireFaultCode::from_label("migration_state_changed"), None);
    assert_eq!(WireFaultCode::from_label("migration_residual_lag"), None);
}

/// The appended rename-freeze code (FK1 §15: numbers only ever append).
#[test]
fn table_rename_in_progress_is_the_new_highest_code() {
    assert_eq!(WireFaultCode::TableRenameInProgress as u64, 113);
    assert_eq!(WireFaultCode::MAX_NUMBER, 113);
    assert_eq!(
        WireFaultCode::TableRenameInProgress.label(),
        "table_rename_in_progress"
    );
    assert_eq!(
        WireFaultCode::from_number(113),
        Some(WireFaultCode::TableRenameInProgress)
    );
    assert_eq!(
        WireFaultCode::from_label("table_rename_in_progress"),
        Some(WireFaultCode::TableRenameInProgress)
    );
    let fault = WireFault::code(WireFaultCode::TableRenameInProgress);
    assert_eq!(wire_encode(&fault).unwrap(), [0x81, 0x00, 113]);
    assert_eq!(wire_decode::<WireFault>(&[0x81, 0x00, 113]).unwrap(), fault);
}

#[test]
fn the_error_code_table_of_the_reference_matches_the_codes() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../docs/guide-docs/reference/ERRORS.md"
    );
    let page = std::fs::read_to_string(path).unwrap();
    let rows: Vec<(String, String)> = page
        .lines()
        .filter_map(|line| {
            let mut cells = line.split('|').map(str::trim).skip(1);
            let number = cells.next()?;
            number.parse::<u64>().ok()?;
            Some((number.to_string(), cells.next()?.to_string()))
        })
        .collect();
    let codes: Vec<(String, String)> = WireFaultCode::all()
        .map(|code| ((code as u64).to_string(), format!("`{}`", code.label())))
        .collect();
    assert_eq!(rows, codes);
}

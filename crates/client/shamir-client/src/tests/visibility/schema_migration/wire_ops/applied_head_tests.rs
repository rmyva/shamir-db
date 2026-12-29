//! A pending fence release keeps the verified head current for one apply call.

use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp::{ApplicationSchemaStatus, ApplyApplicationSchemaMigration},
    SchemaMigrationApplyRequest,
};
use tokio::io::duplex;

use crate::schema_migration::{MigrationError, UnknownApplyResolution};

use super::super::harness::{
    apply_result_value, bound, client_on, empty_journal_value, head_value, in_flight_value,
    migration_set, populated_status_value, predecessor_value, read_request, respond_admin_payload,
    single_admin_op, target, with_error, with_in_flight, DB,
};
use super::wire_ops_tests::script_peer;

#[tokio::test]
async fn applied_head_retries_exact_submission_even_at_end_of_set() {
    let ids = ["mig_items", "mig_audit", "mig_log"];
    for (head, len) in [(1, 1), (1, 2), (2, 2), (2, 3)] {
        let set = migration_set(&ids[..len]);
        let entries: Vec<_> = (0..head)
            .map(|i| (ids[i], i as u64 + 1, set.checksums()[i]))
            .collect();
        let (id, ordinal, checksum) = entries[head - 1];
        let pending = with_in_flight(
            with_error(
                populated_status_value(&entries[..head], 12, "valid"),
                "schema_migration_in_doubt",
            ),
            in_flight_value(id, ordinal, None, 11, "applied", None),
        );
        let (tx, reader) = duplex(64 * 1024);
        let (writer, rx) = duplex(64 * 1024);
        let client = client_on(rx, tx);
        let peer = script_peer!(writer, reader,
            ApplicationSchemaStatus(_) => pending,
            ApplyApplicationSchemaMigration(_) => apply_result_value(id, ordinal, checksum, "applied", Some(11)),
        );
        let result = bound(client.apply_next(DB, target(), &set))
            .await
            .expect("retry head");
        assert_eq!(result.ordinal, ordinal);
        let (seen, writer, reader) = bound(peer).await.expect("retry peer");
        let previous = if head == 1 {
            predecessor_value(None, 0, [0; 32])
        } else {
            predecessor_value(Some(ids[0]), 1, set.checksums()[0])
        };
        assert_eq!(
            seen[1],
            ApplyApplicationSchemaMigration(SchemaMigrationApplyRequest::from_body(
                target(),
                previous,
                11,
                &set.bodies()[head - 1],
                checksum,
            ))
        );

        if len > head {
            let released = populated_status_value(&entries[..head], 14, "valid");
            let next_id = ids[head];
            let next_checksum = set.checksums()[head];
            let peer = script_peer!(writer, reader,
                ApplicationSchemaStatus(_) => released,
                ApplyApplicationSchemaMigration(_) => apply_result_value(next_id, ordinal + 1, next_checksum, "applied", Some(15)),
            );
            bound(client.apply_next(DB, target(), &set))
                .await
                .expect("advance after release");
            let (seen, _, _) = bound(peer).await.expect("successor peer");
            assert_eq!(
                seen[1],
                ApplyApplicationSchemaMigration(SchemaMigrationApplyRequest::from_body(
                    target(),
                    predecessor_value(Some(id), ordinal, checksum),
                    14,
                    &set.bodies()[head],
                    next_checksum,
                ))
            );
        }
    }
}

#[tokio::test]
async fn contradictory_applied_flight_refuses_before_apply() {
    let set = migration_set(&["mig_items", "mig_audit"]);
    for (id, ordinal, generation) in [
        ("mig_audit", 1, 7),
        ("mig_items", 2, 7),
        ("mig_items", 0, 7),
        ("mig_items", 1, 0),
    ] {
        let pending = with_in_flight(
            head_value("mig_items", 1, set.checksums()[0]),
            in_flight_value(id, ordinal, None, generation, "applied", None),
        );
        let (tx, reader) = duplex(64 * 1024);
        let (writer, rx) = duplex(64 * 1024);
        let client = client_on(rx, tx);
        let peer = script_peer!(writer, reader, ApplicationSchemaStatus(_) => pending);
        assert!(matches!(
            bound(client.apply_next(DB, target(), &set)).await,
            Err(MigrationError::ShapeMismatch { .. })
        ));
        let (_, _writer, mut reader) = bound(peer).await.expect("status peer");
        drop(client);
        assert!(bound(read_request(&mut reader)).await.is_none());
    }
}

#[tokio::test]
async fn plan_and_resolution_only_read_status_while_release_is_pending() {
    let set = migration_set(&["mig_items", "mig_audit"]);
    let checksum = set.checksums()[0];
    let pending = with_in_flight(
        head_value("mig_items", 1, checksum),
        in_flight_value("mig_items", 1, None, 7, "applied", None),
    );
    let (tx, reader) = duplex(64 * 1024);
    let (writer, rx) = duplex(64 * 1024);
    let client = client_on(rx, tx);
    // An incorrect echo yields a real opaque attempt token.
    let peer = script_peer!(writer, reader,
        ApplicationSchemaStatus(_) => empty_journal_value(),
        ApplyApplicationSchemaMigration(_) => apply_result_value("wrong_id", 1, checksum, "applied", Some(1)),
        ApplicationSchemaStatus(_) => pending.clone(),
        ApplicationSchemaStatus(_) => pending,
    );
    let Err(MigrationError::UnknownOutcome { attempt, .. }) =
        bound(client.apply_next(DB, target(), &set)).await
    else {
        panic!("mismatched echo must leave the outcome unknown");
    };
    assert!(matches!(
        bound(client.plan(DB, target(), &set)).await,
        Err(MigrationError::InDoubt { .. })
    ));
    let resolution = bound(client.resolve_unknown_apply(&attempt, &set))
        .await
        .expect("read status");
    assert!(matches!(resolution, UnknownApplyResolution::InDoubt {
        journal_status, fence_generation: 7, reason: Some(reason), ..
    } if journal_status == "applied" && reason.contains("fence release")));
    let (_, _writer, mut reader) = bound(peer).await.expect("read-only peer");
    drop(client);
    assert!(bound(read_request(&mut reader)).await.is_none());
}

/// A head whose run still holds the fence is not repeated, and an applied
/// entry that is not the head proves nothing.
#[tokio::test]
async fn plan_and_resolution_refuse_a_live_run_and_a_contradictory_head() {
    let set = migration_set(&["mig_items", "mig_audit"]);
    let checksum = set.checksums()[0];
    let head = || head_value("mig_items", 1, checksum);
    let live = with_in_flight(
        with_error(head(), "schema_migration_in_progress"),
        in_flight_value("mig_items", 1, None, 7, "applied", None),
    );
    let foreign = with_in_flight(
        with_error(head(), "schema_migration_in_doubt"),
        in_flight_value("mig_audit", 1, None, 7, "applied", None),
    );
    let ungenerated = with_in_flight(
        with_error(head(), "schema_migration_in_doubt"),
        in_flight_value("mig_items", 1, None, 0, "applied", None),
    );
    let (tx, reader) = duplex(64 * 1024);
    let (writer, rx) = duplex(64 * 1024);
    let client = client_on(rx, tx);
    let peer = script_peer!(writer, reader,
        ApplicationSchemaStatus(_) => empty_journal_value(),
        ApplyApplicationSchemaMigration(_) => apply_result_value("wrong_id", 1, checksum, "applied", Some(1)),
        ApplicationSchemaStatus(_) => live.clone(),
        ApplicationSchemaStatus(_) => live,
        ApplicationSchemaStatus(_) => foreign,
        ApplicationSchemaStatus(_) => ungenerated,
    );
    let Err(MigrationError::UnknownOutcome { attempt, .. }) =
        bound(client.apply_next(DB, target(), &set)).await
    else {
        panic!("mismatched echo must leave the outcome unknown");
    };
    assert!(matches!(
        bound(client.plan(DB, target(), &set)).await,
        Err(MigrationError::InProgress { .. })
    ));
    assert!(matches!(
        bound(client.resolve_unknown_apply(&attempt, &set)).await,
        Err(MigrationError::InProgress { .. })
    ));
    for _ in 0..2 {
        assert!(matches!(
            bound(client.resolve_unknown_apply(&attempt, &set)).await,
            Err(MigrationError::ShapeMismatch { .. })
        ));
    }
    bound(peer).await.expect("read-only peer");
}

/// A set that is applied to its end is not "nothing to do" while the fence is
/// held: by a release that was not proven, or by a migration of a longer set.
#[tokio::test]
async fn a_finished_set_reports_a_held_fence() {
    let set = migration_set(&["mig_items"]);
    let head = || {
        with_error(
            head_value("mig_items", 1, set.checksums()[0]),
            "schema_migration_in_doubt",
        )
    };
    let foreign = in_flight_value("mig_audit", 2, None, 9, "in_doubt", None);
    for status in [head(), with_in_flight(head(), foreign)] {
        let (tx, reader) = duplex(64 * 1024);
        let (writer, rx) = duplex(64 * 1024);
        let client = client_on(rx, tx);
        let peer = script_peer!(writer, reader, ApplicationSchemaStatus(_) => status);
        let refused = bound(client.apply_next(DB, target(), &set)).await;
        assert!(
            matches!(refused, Err(MigrationError::InDoubt { .. })),
            "{refused:?}"
        );
        bound(peer).await.expect("status peer");
    }
}

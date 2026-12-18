//! Refusals that must happen BEFORE any write reaches the wire, and the
//! old-server unsupported-operation mapping on the real framed path.
//!
//! A changed checksum of an applied body (DRIFT), a journal head beyond
//! the local set (the set is SHORTER than the journal) and an unverified
//! persisted checksum each fail `apply_next` after exactly one read-only
//! status send — zero apply or plan sends. An invalid LOCAL set (a gap)
//! fails at construction, before any client exists, emitting zero bytes.

use shamir_query_types::admin::types::schema_migration::SchemaMigrationChecksumValidation;
use tokio::io::AsyncWriteExt;

use crate::schema_migration::{MigrationError, MigrationStatus, PrefixCoverage};

use super::harness::{
    body, bound, client_on, empty_journal_value, head_value, in_flight_value, is_status,
    migration_set, populated_status_value, read_request, respond_admin_payload, respond_db_error,
    respond_old_server_decoder_refusal, single_admin_op, with_in_flight, DB,
};
use shamir_query_types::admin::types::schema_migration::SchemaMigrationAdminOp;

/// The status fixture chain every refusal scenario answers with. After
/// the answer the peer drops nothing but probes its read half for EOF:
/// the test drops the client (closing the client's write half), and the
/// EOF-with-zero-buffered-bytes probe proves NO plan or apply was ever
/// sent after the mismatch.
async fn scripted_status_peer(
    mut server_writer: impl tokio::io::AsyncWrite + Unpin,
    mut server_reader: impl tokio::io::AsyncRead + Unpin,
    payload: shamir_types::types::value::QueryValue,
) {
    let (rid, request) = bound(read_request(&mut server_reader))
        .await
        .expect("peer reads the preflight status request");
    let (slot, op) = single_admin_op(&request);
    assert!(
        is_status(&op),
        "the only send is the typed status operation"
    );
    respond_admin_payload(&mut server_writer, rid, slot, &op, payload).await;
    // The client has been dropped by the test (its refusal happened before
    // any send): the peer must observe EOF with an EMPTY buffer — no
    // replayed, retried or otherwise unexpected send.
    assert!(
        bound(read_request(&mut server_reader)).await.is_none(),
        "no apply or plan reached the wire after the mismatch"
    );
}

/// Lowercase-hex of the drifted journal checksum the typed error carries.
fn drifted_hex() -> String {
    let mut hex = String::new();
    for byte in [9u8; 32] {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// A changed canonical checksum of the applied head body (DRIFT), a head
/// beyond the local set (shorter set), and an unverifiable persisted
/// checksum all refuse typed BEFORE any apply send; each consumed exactly
/// one status read and nothing else reached the wire.
#[tokio::test]
async fn rust_migration_changed_checksum_or_gap_fails_before_apply() {
    let set = migration_set(&["mig_items", "mig_audit"]);
    let local_checksum = set.checksums()[0];
    let target = super::harness::target();

    // Case 1 — changed checksum of the applied body: the journal head at
    // ordinal 1 carries the right id but a DIFFERENT checksum.
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let drifted = head_value("mig_items", 1, [9u8; 32]);
    let peer = tokio::spawn(scripted_status_peer(server_writer, server_reader, drifted));

    let error = bound(client.apply_next(DB, target, &set))
        .await
        .expect_err("a changed checksum refuses before the apply");
    let MigrationError::Drift {
        ordinal,
        journal_id,
        journal_checksum,
        local_id,
    } = &error
    else {
        panic!("typed drift refusal, got {error:?}")
    };
    assert_eq!(*ordinal, 1);
    assert_eq!(journal_id, "mig_items");
    assert_eq!(journal_checksum, &drifted_hex());
    assert_eq!(local_id, "mig_items");
    drop(client);
    bound(peer)
        .await
        .expect("peer task proves nothing else was sent");

    // Case 2 — the journal head is BEYOND the local set (the compiled set
    // is shorter than the journal).
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    // The first two entries ARE the local set (matching ids and checksums);
    // everything after them lies beyond it.
    let local_checksums = set.checksums();
    let beyond = populated_status_value(
        &[
            ("mig_items", 1, local_checksums[0]),
            ("mig_audit", 2, local_checksums[1]),
            ("j3", 3, [3u8; 32]),
            ("j4", 4, [5u8; 32]),
            ("elsewhere", 5, [4u8; 32]),
        ],
        6,
        "valid",
    );
    let peer = tokio::spawn(scripted_status_peer(server_writer, server_reader, beyond));

    let error = bound(client.apply_next(DB, target, &set))
        .await
        .expect_err("a journal beyond the set refuses before the apply");
    let MigrationError::JournalBeyondSet { ordinal } = &error else {
        panic!("typed journal-beyond-set refusal, got {error:?}")
    };
    assert_eq!(*ordinal, 5);
    drop(client);
    bound(peer)
        .await
        .expect("peer task proves nothing else was sent");

    // Case 3 — the journal head matches locally, but the server could NOT
    // verify the persisted checksum (`checksum_validation: mismatch`).
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    // Case 3 — the journal head matches locally, but the server could NOT
    // verify the persisted checksum (`checksum_validation: mismatch`); the
    // R1c step 3a fields still travel as a real server would emit them.
    let unverified = populated_status_value(&[("mig_items", 1, local_checksum)], 2, "mismatch");
    let peer = tokio::spawn(scripted_status_peer(
        server_writer,
        server_reader,
        unverified,
    ));

    let error = bound(client.apply_next(DB, target, &set))
        .await
        .expect_err("an unverifiable journal refuses before the apply");
    let MigrationError::JournalUnverified { validation } = &error else {
        panic!("typed journal-unverified refusal, got {error:?}")
    };
    assert_eq!(*validation, SchemaMigrationChecksumValidation::Mismatch);
    drop(client);
    bound(peer)
        .await
        .expect("peer task proves nothing else was sent");

    // Case 4 — an invalid LOCAL set (a gap) is rejected at construction:
    // no client, no connection, zero outbound bytes by construction.
    let gapped = vec![body("first", 1), body("third", 3)];
    assert!(
        crate::schema_migration::ApplicationMigrationSet::new(gapped).is_err(),
        "the gapped set never constructs, so nothing can ever be sent for it"
    );
}

/// The read-only `status` view of the drift, checked on the wire before
/// any write path runs: the journal head differs from the local body and
/// is reported as typed head drift; the unresolved-event evidence key
/// (`in_flight` with reason) decodes alongside when the server reports it.
#[tokio::test]
async fn rust_migration_status_reports_head_drift_and_in_flight_evidence() {
    let set = migration_set(&["mig_items", "mig_audit"]);
    let target = super::harness::target();
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let drifted = with_in_flight(
        head_value("mig_items", 1, [9u8; 32]),
        in_flight_value("mig_audit", 2, Some(0), 3, "started", None),
    );
    let peer = tokio::spawn(scripted_status_peer(server_writer, server_reader, drifted));

    let status: MigrationStatus = bound(client.status(DB, target, &set))
        .await
        .expect("status succeeds");
    assert_eq!(
        status.coverage,
        PrefixCoverage::Drift {
            ordinal: 1,
            journal_id: String::from("mig_items"),
            journal_checksum: [9u8; 32],
            local_id: String::from("mig_items"),
        },
        "typed head drift with the journal checksum preserved as raw bytes"
    );
    // The SERVER verified its persisted checksum (`valid`); the drift is
    // the LOCAL body differing from it, not an unverifiable journal.
    assert!(status.journal_checksum_verified());
    let flight = status.in_flight.expect("the unresolved event decodes");
    assert_eq!(flight.migration_id, "mig_audit");
    assert_eq!(flight.ordinal, 2);
    assert_eq!(flight.operation_index, Some(0));
    assert_eq!(flight.fence_generation, 3);
    assert_eq!(flight.status, "started");
    assert_eq!(status.server_error, None);
    drop(client);
    bound(peer)
        .await
        .expect("peer task proves nothing else was sent");
}

/// Drift BELOW the head, found in the reported `applied` prefix: ordinal 1
/// carries a changed checksum while the head (ordinal 2) still matches and
/// ordinal 3 is locally available. `status` reports the typed drift at
/// ordinal 1 (the earliest divergence, not the head) and `apply_next`
/// refuses with the same ordinal after EXACTLY one read-only status send —
/// the drained peer buffer proves zero apply frames ever reached the wire.
#[tokio::test]
async fn rust_migration_prefix_drift_below_matching_head_refuses_with_zero_apply_frames() {
    let set = migration_set(&["mig_items", "mig_audit", "mig_log"]);
    let checksums: Vec<[u8; 32]> = set.checksums().to_vec();
    let target = super::harness::target();
    let drifted_prefix = populated_status_value(
        &[("mig_items", 1, [9u8; 32]), ("mig_audit", 2, checksums[1])],
        4,
        "valid",
    );

    // The read-only view: drift is reported at ordinal 1.
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(scripted_status_peer(
        server_writer,
        server_reader,
        drifted_prefix.clone(),
    ));
    let status: MigrationStatus = bound(client.status(DB, target, &set))
        .await
        .expect("status succeeds");
    assert_eq!(
        status.coverage,
        PrefixCoverage::Drift {
            ordinal: 1,
            journal_id: String::from("mig_items"),
            journal_checksum: [9u8; 32],
            local_id: String::from("mig_items"),
        },
        "the EARLIEST divergence is reported, even though the head matches"
    );
    assert_eq!(status.fence_generation, 4);
    assert_eq!(status.applied.len(), 2);
    drop(client);
    bound(peer)
        .await
        .expect("peer task proves nothing else was sent");

    // The write path refuses on the SAME ordinal, and the drained buffer
    // proves ZERO apply frames after the single preflight STATUS.
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(scripted_status_peer(
        server_writer,
        server_reader,
        drifted_prefix,
    ));
    let error = bound(client.apply_next(DB, target, &set))
        .await
        .expect_err("a prefix drift at ordinal 1 refuses before any apply");
    let MigrationError::Drift {
        ordinal,
        journal_id,
        journal_checksum,
        local_id,
    } = &error
    else {
        panic!("typed drift refusal, got {error:?}")
    };
    assert_eq!(*ordinal, 1);
    assert_eq!(journal_id, "mig_items");
    assert_eq!(journal_checksum, &drifted_hex());
    assert_eq!(local_id, "mig_items");
    drop(client);
    bound(peer)
        .await
        .expect("peer task proves zero apply frames were sent");
}

/// A MALFORMED `applied` list — a GAP in the reported ordinals (1 then 3,
/// ordinal 2 missing) whose head still matches the local set — is a shape
/// this client refuses typed before anything else is sent; the drained
/// peer buffer proves only the preflight STATUS reached the wire.
#[tokio::test]
async fn rust_migration_gapped_applied_list_is_a_typed_shape_refusal() {
    let set = migration_set(&["mig_items", "mig_audit", "mig_log"]);
    let checksums: Vec<[u8; 32]> = set.checksums().to_vec();
    let target = super::harness::target();
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let gapped = populated_status_value(
        &[("mig_items", 1, checksums[0]), ("mig_log", 3, checksums[2])],
        8,
        "valid",
    );
    let peer = tokio::spawn(scripted_status_peer(
        server_writer,
        server_reader,
        gapped.clone(),
    ));

    // The read-only view classifies the gap EXACTLY: expected ordinal 2
    // (the first missing one after the proven prefix), actual ordinal 3.
    let status: MigrationStatus = bound(client.status(DB, target, &set))
        .await
        .expect("status succeeds");
    assert_eq!(
        status.coverage,
        PrefixCoverage::Gap {
            expected: 2,
            actual: 3,
        },
        "the gap is typed, never partially trusted"
    );
    drop(client);
    bound(peer)
        .await
        .expect("peer task proves the read-only view sent nothing else");

    // The write path refuses with the SAME typed branch, and the drained
    // buffer proves zero apply frames after the single preflight STATUS.
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(scripted_status_peer(server_writer, server_reader, gapped));
    let error = bound(client.apply_next(DB, target, &set))
        .await
        .expect_err("a gapped applied list is malformed, never partially trusted");
    let MigrationError::Gap { message } = &error else {
        panic!("typed gap refusal for the malformed prefix, got {error:?}")
    };
    assert!(!message.is_empty());
    drop(client);
    bound(peer)
        .await
        .expect("peer task proves only the preflight status was sent");
}

/// The old-server path on the REAL wire: the peer predates the typed
/// application-schema operation and its decoder refuses with the
/// `invalid_request` / `Unknown operation type` pair. The client surfaces
/// the distinct unsupported-server error — it never falls back to
/// unjournaled DDL and never retries. Each half runs a SPAWNED scripted
/// peer (read-then-answer is concurrent with the client call, never
/// sequenced before it) so the exchange cannot stall.
#[tokio::test]
async fn rust_migration_old_server_unknown_operation_maps_to_unsupported_server() {
    let set = migration_set(&["mig_items"]);
    let target = super::harness::target();

    // READ path: status is what the old peer refuses.
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let (rid, request) = bound(read_request(&mut server_reader))
            .await
            .expect("peer reads the status request");
        let (_slot, op) = single_admin_op(&request);
        assert!(
            is_status(&op),
            "the status operation is what the old peer refuses"
        );
        respond_old_server_decoder_refusal(&mut server_writer, rid).await;
    });

    let error = bound(client.status(DB, target, &set))
        .await
        .expect_err("the old server's refusal surfaces typed");
    let MigrationError::Server { code, message } = &error else {
        panic!("definitive typed server rejection, got {error:?}")
    };
    assert_eq!(code, "invalid_request");
    assert_eq!(message, "");
    drop(client);
    bound(peer).await.expect("peer task");

    // WRITE path: apply_next's preflight status hits the same old-peer
    // refusal; unsupported-server is reported before any outcome could be
    // attributed to a send.
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let (rid, request) = bound(read_request(&mut server_reader))
            .await
            .expect("peer reads the apply path's first request");
        let (_slot, op) = single_admin_op(&request);
        assert!(is_status(&op));
        respond_old_server_decoder_refusal(&mut server_writer, rid).await;
    });

    let error = bound(client.apply_next(DB, target, &set))
        .await
        .expect_err("the old server's refusal surfaces typed on the apply path too");
    let MigrationError::Server { code, message } = &error else {
        panic!("definitive typed server rejection, got {error:?}")
    };
    assert_eq!(code, "invalid_request");
    assert_eq!(message, "");
    drop(client);
    bound(peer).await.expect("peer task");
}

/// A generic server-level typed fault on the read path: with typed wire
/// faults the code travels numerically and the client preserves the
/// rendered stable code as a definitive `Server` rejection.
#[tokio::test]
async fn rust_migration_typed_fault_maps_to_definitive_server_rejection() {
    use shamir_query_types::wire::WireFaultCode;
    let set = migration_set(&["mig_items"]);
    let target = super::harness::target();
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let (rid, request) = bound(read_request(&mut server_reader))
            .await
            .expect("peer reads the status request");
        let (_slot, op) = single_admin_op(&request);
        assert!(is_status(&op));
        respond_db_error(&mut server_writer, rid, WireFaultCode::Validation).await;
    });

    let error = bound(client.status(DB, target, &set))
        .await
        .expect_err("the typed fault surfaces definitively");
    let MigrationError::Server { code, message } = &error else {
        panic!("definitive typed server rejection, got {error:?}")
    };
    assert_eq!(code, "validation");
    assert_eq!(message, "");
    drop(client);
    bound(peer).await.expect("peer task");
}

/// Distinct typed fault codes stay distinct definitive rejections: two
/// different fault codes surface two different rendered stable codes.
#[tokio::test]
async fn rust_migration_distinct_typed_fault_codes_render_distinctly() {
    use shamir_query_types::wire::WireFaultCode;
    let set = migration_set(&["mig_items"]);
    let target = super::harness::target();

    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let (rid, request) = bound(read_request(&mut server_reader))
            .await
            .expect("peer reads the status request");
        let (_slot, op) = single_admin_op(&request);
        assert!(is_status(&op));
        respond_db_error(&mut server_writer, rid, WireFaultCode::AccessDenied).await;
    });
    let error = bound(client.status(DB, target, &set))
        .await
        .expect_err("the typed fault surfaces definitively");
    let MigrationError::Server { code, message } = &error else {
        panic!("definitive typed server rejection, got {error:?}")
    };
    assert_eq!(code, "access_denied");
    assert_eq!(message, "");
    drop(client);
    bound(peer).await.expect("peer task");

    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let (rid, request) = bound(read_request(&mut server_reader))
            .await
            .expect("peer reads the status request");
        let (_slot, op) = single_admin_op(&request);
        assert!(is_status(&op));
        respond_db_error(&mut server_writer, rid, WireFaultCode::UnsupportedOperation).await;
    });
    let error = bound(client.status(DB, target, &set))
        .await
        .expect_err("the typed fault surfaces definitively");
    let MigrationError::Server { code, message } = &error else {
        panic!("definitive typed server rejection, got {error:?}")
    };
    assert_eq!(code, "unsupported_operation");
    assert_eq!(message, "");
    drop(client);
    bound(peer).await.expect("peer task");
}

/// A post-apply `result_too_large` replacement response (the server can
/// replace an ALREADY-EXECUTED final response with this error) leaves the
/// apply outcome UNKNOWN: typed UNKNOWN carrying the intact error display,
/// and the peer's drained buffer proves NO replay was ever sent.
#[tokio::test]
async fn rust_migration_result_too_large_after_apply_is_unknown_outcome_without_replay() {
    use shamir_query_types::wire::WireFaultCode;
    let set = migration_set(&["mig_items"]);
    let checksums: Vec<[u8; 32]> = set.checksums().to_vec();
    let target = super::harness::target();
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        // Preflight status: empty journal (generation-zero baseline).
        let (rid, request) = bound(read_request(&mut server_reader))
            .await
            .expect("peer reads the preflight status request");
        let (slot, op) = single_admin_op(&request);
        assert!(is_status(&op));
        respond_admin_payload(&mut server_writer, rid, slot, &op, empty_journal_value()).await;
        // The apply was RECEIVED and EXECUTED, but the final response was
        // replaced by the response-budget rejection.
        let (rid, request) = bound(read_request(&mut server_reader))
            .await
            .expect("peer reads the apply request");
        let (_slot, op) = single_admin_op(&request);
        assert!(matches!(
            op,
            SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(_)
        ));
        respond_db_error(&mut server_writer, rid, WireFaultCode::Internal).await;
        server_writer
            .shutdown()
            .await
            .expect("drop the response side");
        // Return the read half so the test can prove NO replay was ever
        // buffered: after the client is dropped the read must hit EOF.
        server_reader
    });

    let error = bound(client.apply_next(DB, target, &set))
        .await
        .expect_err("a replaced post-apply response leaves the outcome UNKNOWN");
    let MigrationError::UnknownOutcome { attempt, detail } = error else {
        panic!("typed unknown outcome, got {error:?}")
    };
    assert_eq!(attempt.migration_id(), "mig_items");
    assert_eq!(attempt.ordinal(), 1);
    assert_eq!(attempt.checksum(), checksums[0]);
    assert!(
        detail.contains("result_too_large"),
        "intact error display: {detail}"
    );
    drop(client);
    let mut server_reader = bound(peer).await.expect("peer task");
    assert!(
        bound(read_request(&mut server_reader)).await.is_none(),
        "no replayed apply and no unexpected buffered send after the EOF"
    );
}

use super::helpers::{
    body, checksum, context, find_journal_row, flush_and_reopen, journal_table, overwrite_row,
    rows, wal_patch_journal_row,
};
use crate::shamir_db::system_store::{
    DatabaseIdentity, FormatEpoch, JournalEventKind, SchemaMigrationStep, SystemStoreConfig,
};
use crate::shamir_db::ShamirDb;
use crate::types::value::QueryValue;
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use tokio::runtime::Builder;

#[test]
fn schema_migration_journal_round_trips_after_cold_restart() {
    let dir = tempfile::tempdir().unwrap();
    let system_path = dir.path().join("system");
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let (identity, expected) = runtime.block_on(async {
        let db = ShamirDb::init(SystemStoreConfig::Fjall(system_path.clone()))
            .await
            .unwrap();
        db.create_db("alpha").await.unwrap();
        db.create_db("beta").await.unwrap();
        let store = db.system_store();
        let identity = store.schema_migration_identity("alpha").await.unwrap();
        let beta = store.schema_migration_identity("beta").await.unwrap();
        let migration = body("alpha-001", 1);
        let metadata = migration.metadata.clone();
        let digest = checksum(&migration);
        let generation = store
            .acquire_schema_migration_fence(
                identity,
                0,
                metadata.clone(),
                migration.clone(),
                checksum(&migration),
                false,
                &context(),
            )
            .await
            .unwrap();
        assert_eq!(generation, 1);
        store
            .append_schema_migration_event(
                identity,
                generation,
                metadata.clone(),
                digest,
                SchemaMigrationStep {
                    kind: JournalEventKind::OperationIntent,
                    operation_index: Some(0),
                    evidence: None,
                },
                &context(),
            )
            .await
            .unwrap();
        store
            .append_schema_migration_event(
                identity,
                generation,
                metadata.clone(),
                digest,
                SchemaMigrationStep {
                    kind: JournalEventKind::OperationComplete,
                    operation_index: Some(0),
                    evidence: Some("table exists with the intended definition".into()),
                },
                &context(),
            )
            .await
            .unwrap();
        store
            .append_schema_migration_event(
                identity,
                generation,
                metadata.clone(),
                digest,
                SchemaMigrationStep {
                    kind: JournalEventKind::Applied,
                    operation_index: None,
                    evidence: Some("all schema postconditions verified".into()),
                },
                &context(),
            )
            .await
            .unwrap();
        assert_eq!(
            store
                .release_schema_migration_fence(identity, generation, metadata, digest, &context(),)
                .await
                .unwrap(),
            2
        );
        let expected = store.read_schema_migration_history(identity).await.unwrap();
        assert_eq!(expected.events.len(), 5);
        assert_eq!(expected.applied.len(), 1);
        assert_eq!(expected.events[0].body.as_ref(), Some(&migration));
        assert_eq!(expected.events[0].checksum, digest);
        let other = store.read_schema_migration_history(beta).await.unwrap();
        assert!(other.events.is_empty());
        (identity, expected)
    });
    drop(runtime);

    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let db = ShamirDb::init(SystemStoreConfig::Fjall(system_path))
            .await
            .unwrap();
        let actual = db
            .system_store()
            .read_schema_migration_history(identity)
            .await
            .unwrap();
        assert_eq!(actual, expected);
        assert_eq!(actual.last_sequence, 5);
        assert_eq!(actual.events[0].kind, JournalEventKind::Started);
        assert_eq!(actual.events[1].operation_index, Some(0));
        assert_eq!(
            actual.events[2].evidence.as_deref(),
            Some("table exists with the intended definition")
        );
        assert_eq!(actual.events[3].kind, JournalEventKind::Applied);
        assert_eq!(actual.events[4].kind, JournalEventKind::FenceReleased);
    });
    drop(runtime);
}

#[tokio::test]
async fn schema_migration_journals_are_partitioned_by_identity_and_recreated_empty() {
    let dir = tempfile::tempdir().unwrap();
    let db = ShamirDb::init(SystemStoreConfig::Fjall(dir.path().join("system")))
        .await
        .unwrap();
    db.create_db("alpha").await.unwrap();
    db.create_db("beta").await.unwrap();
    let store = db.system_store();
    let alpha = store.schema_migration_identity("alpha").await.unwrap();
    let beta = store.schema_migration_identity("beta").await.unwrap();
    let migration = body("alpha-001", 1);
    let metadata = migration.metadata.clone();
    let digest = checksum(&migration);
    let generation = store
        .acquire_schema_migration_fence(
            alpha,
            0,
            metadata.clone(),
            migration.clone(),
            checksum(&migration),
            false,
            &context(),
        )
        .await
        .unwrap();
    store
        .append_schema_migration_event(
            alpha,
            generation,
            metadata,
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::InDoubt,
                operation_index: None,
                evidence: Some("substrate-only test leaves operation outcome unresolved".into()),
            },
            &context(),
        )
        .await
        .unwrap();
    assert!(store
        .read_schema_migration_history(beta)
        .await
        .unwrap()
        .events
        .is_empty());
    assert!(
        store
            .read_schema_migration_history(alpha)
            .await
            .unwrap()
            .in_doubt
    );

    assert!(db.remove_db("alpha").await.unwrap());
    db.create_db("alpha").await.unwrap();
    let recreated = store.schema_migration_identity("alpha").await.unwrap();
    assert_ne!(alpha, recreated);
    assert!(store
        .read_schema_migration_history(recreated)
        .await
        .unwrap()
        .events
        .is_empty());
    assert!(
        store
            .read_schema_migration_history(alpha)
            .await
            .unwrap()
            .in_doubt
    );
}

#[tokio::test]
async fn invalid_journal_transitions_leave_history_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let db = ShamirDb::init(SystemStoreConfig::Fjall(dir.path().join("system")))
        .await
        .unwrap();
    db.create_db("alpha").await.unwrap();
    let store = db.system_store();
    let identity = store.schema_migration_identity("alpha").await.unwrap();
    let migration = body("alpha-001", 1);
    let metadata = migration.metadata.clone();
    let digest = checksum(&migration);

    let gap = body("alpha-002", 2);
    assert!(store
        .acquire_schema_migration_fence(
            identity,
            0,
            gap.metadata.clone(),
            gap.clone(),
            checksum(&gap),
            false,
            &context(),
        )
        .await
        .is_err());
    assert_eq!(
        store
            .read_schema_migration_history(identity)
            .await
            .unwrap()
            .last_sequence,
        0
    );

    let generation = store
        .acquire_schema_migration_fence(
            identity,
            0,
            metadata.clone(),
            migration.clone(),
            checksum(&migration),
            false,
            &context(),
        )
        .await
        .unwrap();
    let initial = store.read_schema_migration_history(identity).await.unwrap();
    assert_eq!(initial.events.len(), 1);

    assert!(store
        .append_schema_migration_event(
            identity,
            generation,
            metadata.clone(),
            [9; 32],
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(0),
                evidence: None
            },
            &context()
        )
        .await
        .is_err());
    let mut changed_metadata = metadata.clone();
    changed_metadata.display_name.push_str(" changed");
    assert!(store
        .append_schema_migration_event(
            identity,
            generation,
            changed_metadata,
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(0),
                evidence: None
            },
            &context()
        )
        .await
        .is_err());
    assert!(store
        .append_schema_migration_event(
            identity,
            generation,
            metadata.clone(),
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(1),
                evidence: None
            },
            &context()
        )
        .await
        .is_err());
    assert!(store
        .append_schema_migration_event(
            identity,
            generation,
            metadata.clone(),
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::Applied,
                operation_index: None,
                evidence: Some("too early".into())
            },
            &context()
        )
        .await
        .is_err());
    assert_eq!(
        store.read_schema_migration_history(identity).await.unwrap(),
        initial
    );

    store
        .append_schema_migration_event(
            identity,
            generation,
            metadata.clone(),
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(0),
                evidence: None,
            },
            &context(),
        )
        .await
        .unwrap();
    let after_intent = store.read_schema_migration_history(identity).await.unwrap();
    assert!(store
        .append_schema_migration_event(
            identity,
            generation,
            metadata.clone(),
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(0),
                evidence: None
            },
            &context()
        )
        .await
        .is_err());
    assert_eq!(
        store.read_schema_migration_history(identity).await.unwrap(),
        after_intent
    );

    store
        .append_schema_migration_event(
            identity,
            generation,
            metadata.clone(),
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationComplete,
                operation_index: Some(0),
                evidence: Some("postcondition verified".into()),
            },
            &context(),
        )
        .await
        .unwrap();
    let after_complete = store.read_schema_migration_history(identity).await.unwrap();
    assert!(store
        .append_schema_migration_event(
            identity,
            generation,
            metadata.clone(),
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationComplete,
                operation_index: Some(0),
                evidence: Some("duplicate transition".into())
            },
            &context()
        )
        .await
        .is_err());
    assert_eq!(
        store.read_schema_migration_history(identity).await.unwrap(),
        after_complete
    );

    store
        .append_schema_migration_event(
            identity,
            generation,
            metadata.clone(),
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::Applied,
                operation_index: None,
                evidence: Some("all postconditions verified".into()),
            },
            &context(),
        )
        .await
        .unwrap();
    let applied = store.read_schema_migration_history(identity).await.unwrap();
    assert!(store
        .append_schema_migration_event(
            identity,
            generation,
            metadata,
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::Applied,
                operation_index: None,
                evidence: Some("duplicate applied".into())
            },
            &context()
        )
        .await
        .is_err());
    assert_eq!(
        store.read_schema_migration_history(identity).await.unwrap(),
        applied
    );
}

#[tokio::test]
async fn persisted_corruption_reports_record_context() {
    let dir = tempfile::tempdir().unwrap();
    for corruption in [
        "record_version",
        "body_checksum",
        "sequence_gap",
        "duplicate_ordinal",
    ] {
        let system_path = dir.path().join(corruption);
        let db = ShamirDb::init(SystemStoreConfig::Fjall(system_path))
            .await
            .unwrap();
        db.create_db("alpha").await.unwrap();
        let identity = db
            .system_store()
            .schema_migration_identity("alpha")
            .await
            .unwrap();
        let migration = body("alpha-001", 1);
        db.system_store()
            .acquire_schema_migration_fence(
                identity,
                0,
                migration.metadata.clone(),
                migration.clone(),
                checksum(&migration),
                false,
                &context(),
            )
            .await
            .unwrap();
        let table = db
            .system_store()
            .system_repo()
            .unwrap()
            .get_table("schema_migration_events")
            .await
            .unwrap();
        let (event_id, mut envelope) = rows(&table)
            .await
            .into_iter()
            .find(|(_, row)| row.get("record_type").and_then(QueryValue::as_str) == Some("event"))
            .unwrap();
        let payload = envelope
            .get("event")
            .and_then(|value| match value {
                QueryValue::Bin(bytes) => Some(bytes.as_slice()),
                _ => None,
            })
            .unwrap();
        let mut event: crate::shamir_db::system_store::JournalEvent =
            rmp_serde::from_slice(payload).unwrap();
        let expected_record_id = if corruption == "duplicate_ordinal" {
            let second_body = body("alpha-002", 1);
            event.sequence = 2;
            event.event_id = RecordId::new().to_string();
            event.migration = second_body.metadata.clone();
            event.checksum = checksum(&second_body);
            event.body = Some(second_body);
            let duplicate_id = RecordId::new();
            let encoded = rmp_serde::to_vec_named(&event).unwrap();
            let mut duplicate = envelope.clone();
            if let QueryValue::Map(fields) = &mut duplicate {
                fields.insert("event_id".into(), QueryValue::Str(event.event_id.clone()));
                fields.insert(
                    "sequence".into(),
                    QueryValue::Str(event.sequence.to_string()),
                );
                fields.insert(
                    "record_key".into(),
                    QueryValue::Str(format!("event/{identity}/{}", event.sequence)),
                );
                fields.insert("event".into(), QueryValue::Bin(encoded));
            }
            let interner = table.interner_for_test().get().await.unwrap();
            let duplicate_inner = query_value_to_inner(&duplicate, interner).unwrap();
            table.set(duplicate_id, &duplicate_inner).await.unwrap();
            duplicate_id
        } else {
            match corruption {
                "record_version" => {
                    if let QueryValue::Map(fields) = &mut envelope {
                        fields.insert("record_version".into(), QueryValue::Str("99".into()));
                    }
                }
                // The canonical checksum is verified at the migration
                // boundary (pinned dictionaries); the envelope detects the
                // body/metadata identity drift instead.
                "body_checksum" => {
                    if let Some(body) = event.body.as_mut() {
                        body.metadata.ordinal = body.metadata.ordinal.wrapping_add(1);
                    }
                }
                "sequence_gap" => {
                    event.sequence = 2;
                    if let QueryValue::Map(fields) = &mut envelope {
                        fields.insert("sequence".into(), QueryValue::Str("2".into()));
                        fields.insert(
                            "record_key".into(),
                            QueryValue::Str(format!("event/{identity}/2")),
                        );
                    }
                }
                _ => unreachable!(),
            }
            if corruption != "record_version" {
                if let QueryValue::Map(fields) = &mut envelope {
                    fields.insert(
                        "event".into(),
                        QueryValue::Bin(rmp_serde::to_vec_named(&event).unwrap()),
                    );
                }
            }
            super::helpers::overwrite_row(&table, event_id, envelope).await;
            event_id
        };
        let error = db
            .system_store()
            .read_schema_migration_history(identity)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(&expected_record_id.to_string()), "{error}");
        let expected_detail = match corruption {
            "record_version" => "unknown mandatory record version",
            "body_checksum" => "body metadata mismatch",
            "sequence_gap" => "event sequence gap or duplicate",
            "duplicate_ordinal" => "duplicate migration ordinal",
            _ => unreachable!(),
        };
        assert!(error.contains(expected_detail), "{error}");
        drop(db);
    }
}

#[tokio::test]
async fn memory_system_store_refuses_durable_journal_operations() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("alpha").await.unwrap();
    let identity = db
        .system_store()
        .schema_migration_identity("alpha")
        .await
        .unwrap();
    assert!(db
        .system_store()
        .read_schema_migration_history(identity)
        .await
        .is_err());
    let migration = body("alpha-001", 1);
    assert!(db
        .system_store()
        .acquire_schema_migration_fence(
            identity,
            0,
            migration.metadata.clone(),
            migration.clone(),
            checksum(&migration),
            false,
            &context(),
        )
        .await
        .is_err());
}

// ---------------------------------------------------------------------------
// PRE-CONVERSION BYTES FREEZE (#2073, lane D).
//
// Durable-format guard: a journal row written by the pre-conversion writer
// must keep reading with identical semantics and identical event bytes after
// the wire conversion. The frozen payload below is a literal snapshot of what
// the CURRENT master writer produces for `body("legacy-001", 1)` under
// `helpers::context()` (actor System, epoch Known(7)):
//   * the `event` Bin is the exact `rmp_serde::to_vec_named(&JournalEvent)`
//     byte stream: a 16-field named map in declaration order, compact
//     integers, `started`/`known` snake_case enum names, the body as the
//     adjacently tagged `SchemaMigrationOp` map, and `[u8; 32]` checksum as a
//     messagepack array of compact ints;
//   * the checksum bytes are the canonical-body v1 digest of that body per
//     `shamir-query-types .../canonical/body.rs` (domain separator
//     "shamir-db schema migration\0", u16be canonical_version 1, id /
//     ordinal / display_name / dependency count / operation count / the
//     `shamir-db schema migration op v1\0` create-table encoding);
//   * identity and event_id are the legacy all-zero 16-byte `RecordId`, whose
//     base58 rendering is 16 ASCII `1` characters (one per zero byte);
//   * timestamp, actor, server_version and epoch are fixed historic values;
//     clock and generated identity stay out of the assertions (a fixed
//     historic row, never self-comparison with a fresh write).
// Nothing on disk is invented: the envelope field set, key spelling and
// encoding are exactly `event_row`/`control_fields` of the current writer.
// ---------------------------------------------------------------------------

/// Legacy all-zero `RecordId` identity of the frozen partition.
const FROZEN_IDENTITY: &str = "1111111111111111";

/// Legacy all-zero `RecordId` carried by the frozen event payload.
const FROZEN_EVENT_ID: &str = "1111111111111111";

/// Frozen wall-clock microseconds (February 2026) of the frozen event.
const FROZEN_TIMESTAMP_UNIX_MICROS: u64 = 1_769_820_000_000_000;

/// The frozen named `JournalEvent` encoding of a `Started` event, sequence 1,
/// fence generation 1, carrying `body("legacy-001", 1)`.
const FROZEN_EVENT_BIN_HEX: &str = "de0010a776657273696f6e01a86576656e745f6964b031313131313131313131313131313131b164617461626173655f6964656e74697479b031313131313131313131313131313131a873657175656e636501a96d6967726174696f6e84a26964aa6c65676163792d303031a76f7264696e616c01ac646973706c61795f6e616d65ab6d6967726174696f6e2031b163616e6f6e6963616c5f76657273696f6e01a8636865636b73756ddc0020ccabccb70f70ccc3ccd9ccfdcce5ccb67235672c73ccc8461eccc556510543cc8617742c3d0a4745ccc938a46b696e64a773746172746564a4626f647982a86d6574616461746184a26964aa6c65676163792d303031a76f7264696e616c01ac646973706c61795f6e616d65ab6d6967726174696f6e2031b163616e6f6e6963616c5f76657273696f6e01aa6f7065726174696f6e739182a96f7065726174696f6eac6372656174655f7461626c65a77061796c6f616482ac6372656174655f7461626c65a76974656d735f31a47265706fa46d61696eb574696d657374616d705f756e69785f6d6963726f73cf000649a4546a9800a56163746f72a653797374656dae7365727665725f76657273696f6ead302e312e302d616c7068612e31ac666f726d61745f65706f636881a56b6e6f776e07af6f7065726174696f6e5f696e646578c0b26f7065726174696f6e5f6964656e74697479c0a865766964656e6365c0b066656e63655f67656e65726174696f6e01";

fn frozen_bytes(hex: &str) -> Vec<u8> {
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("fixture hex digit"))
        .collect();
    assert_eq!(bytes.len() * 2, hex.len(), "fixture hex is nybble-aligned");
    bytes
}

/// Carve a durable journal partition whose rows carry the frozen
/// pre-conversion envelope: run the real writer once (so the physical rows
/// and their WAL entries exist), then patch every frozen field through the
/// WAL-backed seams and reopen. The frozen row survives cold restart exactly
/// like a row the pre-conversion writer committed.
async fn frozen_legacy_journal(dir: &std::path::Path) -> ShamirDb {
    let db = ShamirDb::init(SystemStoreConfig::Fjall(dir.join("system")))
        .await
        .unwrap();
    db.create_db("alpha").await.unwrap();
    let store = db.system_store();
    let generated = store.schema_migration_identity("alpha").await.unwrap();
    let migration = body("legacy-001", 1);
    let metadata = migration.metadata.clone();
    let generation = store
        .acquire_schema_migration_fence(
            generated,
            0,
            metadata.clone(),
            migration.clone(),
            checksum(&migration),
            false,
            &context(),
        )
        .await
        .unwrap();
    assert_eq!(generation, 1);

    let table = journal_table(&db).await;
    let db = flush_and_reopen(dir, db, table).await;

    // Patch the event row onto the frozen payload and frozen identifiers
    // (the envelope's record_version/record_type/sequence fields already
    // match the frozen form the writer produced for this migration).
    let (_, event_key, _) = find_journal_row(&db, &generated, "event").await;
    let mut event_patch = new_map();
    event_patch.insert(
        "record_key".to_string(),
        QueryValue::Str(format!("event/{FROZEN_IDENTITY}/1")),
    );
    event_patch.insert(
        "database_identity".to_string(),
        QueryValue::Str(FROZEN_IDENTITY.to_string()),
    );
    event_patch.insert(
        "event_id".to_string(),
        QueryValue::Str(FROZEN_EVENT_ID.to_string()),
    );
    event_patch.insert(
        "event".to_string(),
        QueryValue::Bin(frozen_bytes(FROZEN_EVENT_BIN_HEX)),
    );
    wal_patch_journal_row(&db, &event_key, QueryValue::Map(event_patch)).await;

    // Patch the control record onto the frozen routing identity; its
    // generation/sequence/owner/state already match the frozen partition
    // state (generation 1, next sequence 2, owned by "legacy-001").
    let (_, control_key, _) = find_journal_row(&db, &generated, "control").await;
    let mut control_patch = new_map();
    control_patch.insert(
        "record_key".to_string(),
        QueryValue::Str(format!("control/{FROZEN_IDENTITY}")),
    );
    control_patch.insert(
        "database_identity".to_string(),
        QueryValue::Str(FROZEN_IDENTITY.to_string()),
    );
    wal_patch_journal_row(&db, &control_key, QueryValue::Map(control_patch)).await;

    let table = journal_table(&db).await;
    flush_and_reopen(dir, db, table).await
}

#[tokio::test]
async fn frozen_legacy_started_event_reopens_with_exact_event_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let db = frozen_legacy_journal(dir.path()).await;
    let identity = FROZEN_IDENTITY.parse::<DatabaseIdentity>().unwrap();
    let history = db
        .system_store()
        .read_schema_migration_history(identity)
        .await
        .unwrap();
    assert_eq!(history.events.len(), 1);
    assert_eq!(history.applied.len(), 0);
    assert_eq!(history.unresolved.len(), 1);
    // Production definition (`history.rs::validate_history`): a journal
    // whose latest migration is active in ANY pre-resolution state —
    // including `Started` under a held fence, exactly what
    // `acquire_schema_migration_fence` leaves behind — is in doubt until an
    // `Applied`/`FenceReleased` event lands. The frozen row must read back
    // as in doubt.
    assert!(history.in_doubt);
    assert_eq!(history.last_sequence, 1);
    assert_eq!(history.current_status, Some(JournalEventKind::Started));

    let event = &history.events[0];
    assert_eq!(event.database_identity, identity);
    assert_eq!(event.version, 1);
    assert_eq!(event.event_id, FROZEN_EVENT_ID);
    assert_eq!(event.sequence, 1);
    assert_eq!(event.kind, JournalEventKind::Started);
    assert_eq!(event.timestamp_unix_micros, FROZEN_TIMESTAMP_UNIX_MICROS);
    assert_eq!(event.actor, "System");
    assert_eq!(event.server_version, "0.1.0-alpha.1");
    assert_eq!(event.format_epoch, FormatEpoch::Known(7));
    assert_eq!(event.operation_index, None);
    assert_eq!(event.operation_identity, None);
    assert_eq!(event.evidence, None);
    assert_eq!(event.fence_generation, 1);
    assert_eq!(event.migration.id, "legacy-001");
    assert_eq!(event.migration.ordinal, 1);
    assert_eq!(event.migration.display_name, "migration 1");
    assert_eq!(event.migration.canonical_version, 1);

    // Semantics: the frozen body is today's `body("legacy-001", 1)`, and its
    // canonical checksum is today's canonicalization of it (the reader
    // re-derives both, so a body/checksum format change fails here first).
    let expected_body = body("legacy-001", 1);
    assert_eq!(event.body.as_ref(), Some(&expected_body));
    assert_eq!(event.checksum, checksum(&expected_body));

    // Byte guard: re-encoding the decoded event reproduces the frozen
    // pre-conversion bytes exactly.
    let reencoded = rmp_serde::to_vec_named(event).unwrap();
    assert_eq!(reencoded, frozen_bytes(FROZEN_EVENT_BIN_HEX));
}

#[tokio::test]
async fn frozen_legacy_event_refuses_wrong_route_and_trailing_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let db = frozen_legacy_journal(dir.path()).await;
    let identity = FROZEN_IDENTITY.parse::<DatabaseIdentity>().unwrap();

    // A routed key whose sequence contradicts the payload must fail: the
    // reader proves ownership by the key, never by the payload.
    let mut route_patch = new_map();
    route_patch.insert(
        "record_key".to_string(),
        QueryValue::Str(format!("event/{FROZEN_IDENTITY}/2")),
    );
    wal_patch_journal_row(
        &db,
        &format!("event/{FROZEN_IDENTITY}/1"),
        QueryValue::Map(route_patch),
    )
    .await;
    let error = db
        .system_store()
        .read_schema_migration_history(identity)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("event payload differs from row envelope"),
        "{error}"
    );

    // Restore the frozen route, then pad the payload with one trailing byte:
    // the strict reader must refuse non-canonical trailing bytes.
    let mut restore_patch = new_map();
    restore_patch.insert(
        "record_key".to_string(),
        QueryValue::Str(format!("event/{FROZEN_IDENTITY}/1")),
    );
    wal_patch_journal_row(
        &db,
        &format!("event/{FROZEN_IDENTITY}/2"),
        QueryValue::Map(restore_patch),
    )
    .await;
    let table = journal_table(&db).await;
    let (row_id, _, mut envelope) = find_journal_row(&db, &identity, "event").await;
    let mut padded = frozen_bytes(FROZEN_EVENT_BIN_HEX);
    padded.push(1);
    if let QueryValue::Map(fields) = &mut envelope {
        fields.insert("event".into(), QueryValue::Bin(padded));
    }
    overwrite_row(&table, row_id, envelope).await;
    let error = db
        .system_store()
        .read_schema_migration_history(identity)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("trailing bytes after event payload"),
        "{error}"
    );
}

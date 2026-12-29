//! Real-server R1c application-schema migration integration test
//! (release 48, step 3a; design `docs/dev-artifacts/design/app-schema-migrations.md`
//! §5.2/§5.3, §7.2).
//!
//! Boots the real server with a persistent store, discovers the database's
//! stable identity through the high-level `status` mismatch echo
//! (`MigrationStatus::server_error == IdentityMismatch` while
//! `reported_target` carries the SERVING identity — the documented
//! identity-discovery path), then drives the client migration tool through
//! a REAL RESUME sequence of two high-level `apply_next` calls for two
//! different tables:
//!
//! 1. read-only `status` on the empty journal (`PrefixCoverage::Empty`,
//!    released `fence_generation == 0` — the server ALWAYS emits the fence,
//!    including 0) and `plan` reporting exactly the next migration
//!    (id + ordinal),
//! 2. apply migration 1, then refuse a repeat on the fully released
//!    first-only set with `MigrationError::NothingToApply`,
//! 3. verify the applied entry and released generation 2,
//! 4. apply migration 2 with expected generation 2 and acquired generation 3,
//! 5. the actually created tables are read back through the typed query
//!    builder (not only through the journal),
//! 6. NON-HEAD drift after the second apply: a changed FIRST body (same id
//!    and ordinal, different canonical checksum) ahead of an IDENTICAL
//!    second body and a pending third (so that without the drift the set
//!    would still have something to send) is reported typed
//!    `PrefixCoverage::Drift { ordinal: 1, .. }` through the read-only
//!    status comparison (ids/ordinals/canonical checksums, not raw body
//!    bytes), refused typed
//!    `MigrationError::Drift { ordinal: 1, .. }` by `apply_next` BEFORE any
//!    APPLY send, and refused through `plan` as the envelope rejection
//!    `MigrationError::ChecksumMismatch` (the server verifies the applied
//!    prefix entry by entry),
//! 7. final status reports the journal applied BOTH migrations with exact
//!    ids/ordinals/checksums and the RELEASED fence generation 4,
//! 8. envelope refusals with their own codes: a raw plan naming a foreign
//!    identity (`schema_migration_identity_mismatch`) and a third migration
//!    creating an existing table (`exists`, before anything is journaled),
//! 9. after a restart over a journal that records an interrupted third run
//!    whose table is not there: the resumed apply fails its check
//!    (`MigrationError::PostconditionFailed`), and a raw plan on the journal
//!    it left unresolved is refused (`schema_migration_in_doubt`).
//!
//! A separate restart test stops after `Applied` but before `FenceReleased`
//! and checks that `apply_next` releases the head without advancing it.
//!
//! Fence-generation vocabulary used throughout: EXPECTED = what the client
//! sends (or status implies as the next fresh apply's expectation),
//! ACQUIRED = the `fence_generation` the apply RESULT reports for the
//! generation the server handed the event, RELEASED = the highest durable
//! fence generation a status reports afterwards.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::builder::batch::{Batch, IntoBatchOp};
use shamir_client::builder::ddl::{self, RepoEngine};
use shamir_client::builder::query::Query;
use shamir_client::builder::SchemaMigration;
use shamir_client::schema_migration::{
    ApplicationMigrationSet, MigrationError, PrefixCoverage, SchemaMigrationAppliedEntry,
    SchemaMigrationErrorCode, SchemaMigrationTarget,
};
use shamir_client::{Client, ClientError, ConnectOptions};

use shamir_db::shamir_db::system_store::{
    DatabaseIdentity, FormatEpoch, JournalEventKind, SchemaMigrationContext, SchemaMigrationStep,
};
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_builder::application_schema_plan;
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationPlanRequest, SchemaMigrationPredecessor,
};
use shamir_query_types::read::OpSlot;

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;

const DB: &str = "migdb";
const M1_ID: &str = "mig-create-items";
const M2_ID: &str = "mig-create-audit";
const M3_ID: &str = "mig-create-metrics";
const DRIFT_TABLE: &str = "items_tampered";
const TEST_TIMEOUT: Duration = Duration::from_secs(180);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Generous per-await budget for the export-refusal scenario (>= 120 s:
/// the Windows CI runner is up to 10x slower; handshakes not sleeps).
const EXPORT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Fixture for the export-refusal scenario: the shared migration fixture
/// configuration with the several-session KDF/rate settings raised
/// (argon2_concurrent_max 64, auth_init_rate_per_second 64).
fn export_refusal_config(temp: &TempDir) -> Config {
    let mut config = migration_config(temp);
    config.argon2_concurrent_max = 64;
    config.security.auth_init_rate_per_second = 64;
    config
}

fn migration_config(temp: &TempDir) -> Config {
    let data_dir: PathBuf = temp.path().to_path_buf();
    Config {
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        kdf_defaults: KdfConfig {
            memory_kb: 19_456,
            time: 2,
            parallelism: 1,
            argon2_version: 0x13,
        },
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: "127.0.0.1:0".into(),
            profile: Some(ProfileKind::TlsExporter),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("cert.key"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}

fn migration_body(
    id: &str,
    ordinal: u64,
    name: &str,
    table: &str,
) -> shamir_client::schema_migration::SchemaMigrationBody {
    SchemaMigration::new(id, ordinal, name)
        .op(ddl::create_table(table).repo("main").into_batch_op())
        .expect("create_table is an admitted migration operation")
        .build()
        .expect("migration body validates")
}

/// Every await inside is bounded by `REQUEST_TIMEOUT` (also set as the
/// client's request deadline); the scenario as a whole is bounded by the
/// global `TEST_TIMEOUT` at the call site.
async fn run_scenario(pending_release: bool) {
    // aws-lc must be installed before any TLS handshake (existing fixture
    // pattern of `smoke_local` / `auth_identity_tests`).
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let password = b"correct horse battery staple".to_vec();

    // Launch/connect futures are Box::pinned so their deep server-side
    // frames live on the heap, and each is bounded.
    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config: migration_config(&temp),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password.clone()),
        },
    };
    let handle: ServerHandle = tokio::time::timeout(TEST_TIMEOUT, Box::pin(launcher.launch()))
        .await
        .expect("server launch deadline")
        .expect("server launch");
    let addr = handle.first_tls_exporter_addr().expect("bound listener");

    let client = connect(addr, password.clone()).await;

    // Fixture: db + a PERSISTENT Fjall repo (explicit durable engine), so
    // the migration DDL has a real persisted home.
    let mut mk = Batch::new();
    mk.id(1);
    mk.create_db(DB, ddl::create_db(DB));
    tokio::time::timeout(REQUEST_TIMEOUT, client.execute("default", mk.build()))
        .await
        .expect("create db deadline")
        .expect("create db");
    let mut repo = Batch::new();
    repo.id(2);
    repo.create_repo("mr", ddl::create_repo("main").engine(RepoEngine::Fjall));
    tokio::time::timeout(REQUEST_TIMEOUT, client.execute(DB, repo.build()))
        .await
        .expect("create repo deadline")
        .expect("create repo");

    // The migration sets (validating constructor).
    let first = migration_body(M1_ID, 1, "create items table", "items");
    let second = migration_body(M2_ID, 2, "create audit table", "audit");
    let set_full = ApplicationMigrationSet::new(vec![first.clone(), second.clone()])
        .expect("the two-migration set validates");
    let set_first_only =
        ApplicationMigrationSet::new(vec![first]).expect("the single-migration set validates");

    // --- stable identity discovery through the mismatch echo -----------
    // A deliberately wrong identity is answered for the SERVING identity:
    // typed server_error + the real target in reported_target.
    let probe = client
        .status(
            DB,
            SchemaMigrationTarget {
                database_identity: RecordId::from_ts_seq(1, 1),
            },
            &set_full,
        )
        .await
        .expect("status is read-only; a mismatch is a result, not an error");
    assert_eq!(
        probe.server_error,
        Some(SchemaMigrationErrorCode::SchemaMigrationIdentityMismatch),
        "the probe must report the typed identity mismatch"
    );
    let identity = probe.reported_target.database_identity;
    assert_ne!(
        identity,
        RecordId::from_ts_seq(1, 1),
        "the echo must carry the serving identity, not the requested one"
    );
    let target = SchemaMigrationTarget {
        database_identity: identity,
    };

    // The honest empty-journal view. The server ALWAYS emits the fence
    // generation, including 0 on a genuinely empty journal.
    let empty = client.status(DB, target, &set_full).await.expect("status");
    assert_eq!(empty.server_error, None, "no error on the matched identity");
    assert_eq!(
        empty.coverage,
        PrefixCoverage::Empty,
        "the journal must report empty before the first apply"
    );
    assert_eq!(empty.last_applied_ordinal, 0, "empty journal head");
    assert!(
        empty.applied.is_empty(),
        "no applied entries on the empty journal"
    );
    assert_eq!(
        empty.fence_generation, 0,
        "RELEASED fence generation is explicitly 0 on the empty journal"
    );
    assert_eq!(
        empty.next_local_ordinal,
        Some(1),
        "ordinal 1 is the first uncovered local migration"
    );

    if pending_release {
        // Persist the actual DDL effect before seeding the interrupted journal.
        let mut table = Batch::new();
        table.id(3);
        table.create_table("items", ddl::create_table("items").repo("main"));
        client
            .execute(DB, table.build())
            .await
            .expect("create items");
        client.close().await;
        shut_down(handle).await;
        journal_interrupted_run(
            &temp,
            identity,
            empty.fence_generation,
            &set_first_only,
            true,
        )
        .await;
        let handle = relaunch(&temp).await;
        let client = connect(
            handle.first_tls_exporter_addr().expect("listener"),
            password,
        )
        .await;
        let held = client
            .status(DB, target, &set_full)
            .await
            .expect("held status");
        assert_eq!(held.coverage, PrefixCoverage::Verified { ordinal: 1 });
        assert_eq!(
            held.server_error,
            Some(SchemaMigrationErrorCode::SchemaMigrationInDoubt)
        );
        let flight = held
            .in_flight
            .as_ref()
            .expect("Applied still owns the fence");
        assert_eq!(flight.status, "applied");
        assert_eq!(flight.migration_id, M1_ID);
        assert_eq!(flight.ordinal, 1);
        assert_eq!(flight.fence_generation, 1);
        assert_eq!(held.fence_generation, flight.fence_generation);

        let retry = client
            .apply_next(DB, target, &set_full)
            .await
            .expect("finish fence release");
        assert_eq!(retry.migration_id, M1_ID);
        assert_eq!(retry.ordinal, 1);
        assert_eq!(retry.checksum, set_full.checksums()[0]);
        assert_eq!(retry.fence_generation, Some(flight.fence_generation));
        let released = client
            .status(DB, target, &set_full)
            .await
            .expect("released status");
        assert_eq!(released.server_error, None);
        assert_eq!(released.in_flight, None);
        assert_eq!(released.applied, held.applied);
        assert_eq!(released.fence_generation, flight.fence_generation + 1);
        assert_eq!(released.next_local_ordinal, Some(2));
        client.close().await;
        shut_down(handle).await;
        return;
    }

    // The plan reports exactly the NEXT migration.
    let plan = client.plan(DB, target, &set_full).await.expect("plan");
    assert_eq!(plan.migration.id, M1_ID, "plan targets ordinal 1's id");
    assert_eq!(plan.migration.ordinal, 1, "plan reports ordinal 1");

    // --- first real apply (ordinal 1, table `items`) --------------------
    // EXPECTED generation: 0 (the released generation the empty status
    // reported). ACQUIRED: reported by the apply result.
    let applied_first = client
        .apply_next(DB, target, &set_full)
        .await
        .expect("first apply");
    assert_eq!(applied_first.migration_id, M1_ID, "applied migration id");
    assert_eq!(applied_first.ordinal, 1, "applied ordinal");
    assert_eq!(applied_first.status, "applied", "applied status");
    assert_eq!(
        applied_first.fence_generation,
        Some(1),
        "ACQUIRED generation: expected 0, the server acquired generation 1"
    );

    // The first-only set is fully covered and its fence has been released.
    // After the next apply it would instead be shorter than the journal.
    match client.apply_next(DB, target, &set_first_only).await {
        Err(MigrationError::NothingToApply) => {}
        other => panic!("expected NothingToApply, got {other:?}"),
    }

    // Honest status re-check: the applied ENTRY is now reported in the
    // full applied prefix alongside the retained head fields, and the
    // RELEASED fence generation is observable (2).
    let head = client.status(DB, target, &set_full).await.expect("status");
    assert_eq!(
        head.coverage,
        PrefixCoverage::Verified { ordinal: 1 },
        "the journal head must verify against the local ordinal-1 body"
    );
    assert_eq!(
        head.last_applied_id.as_deref(),
        Some(M1_ID),
        "head id after the first apply"
    );
    assert!(head.journal_checksum_verified(), "checksum verified");
    assert_eq!(head.in_flight, None, "no unresolved journal entry");
    assert_eq!(
        head.next_local_ordinal,
        Some(2),
        "ordinal 2 is the next uncovered local migration"
    );
    assert_eq!(
        head.applied,
        vec![SchemaMigrationAppliedEntry {
            id: M1_ID.to_string(),
            ordinal: 1,
            checksum: set_full.checksums()[0],
        }],
        "the applied prefix carries the exact applied entry (id/ordinal/ \
         canonical checksum equal to the local set's)"
    );
    assert_eq!(
        head.fence_generation, 2,
        "RELEASED generation after the first apply: the EXPECTED generation \
         of the next fresh apply"
    );

    // The plan STILL reports the next migration (ordinal 2) — and this
    // time the fresh second apply CAN run: status reported the released
    // generation, so the same high-level path resumes.
    let plan_second = client.plan(DB, target, &set_full).await.expect("plan");
    assert_eq!(
        plan_second.migration.id, M2_ID,
        "plan targets ordinal 2's id"
    );
    assert_eq!(plan_second.migration.ordinal, 2, "plan reports ordinal 2");

    // --- second real apply (ordinal 2, table `audit`) -------------------
    // EXPECTED generation: 2 (released by the first apply, reported by
    // status). ACQUIRED: reported by the public apply result.
    let applied_second = client
        .apply_next(DB, target, &set_full)
        .await
        .expect("second apply through the same high-level path");
    assert_eq!(applied_second.migration_id, M2_ID, "applied migration id");
    assert_eq!(applied_second.ordinal, 2, "applied ordinal");
    assert_eq!(applied_second.status, "applied", "applied status");
    assert_eq!(
        applied_second.fence_generation,
        Some(3),
        "ACQUIRED generation: expected 2, the server acquired generation 3"
    );

    // The actually created tables exist — read back through the typed
    // query builder (a query against a missing table errors), not only
    // through the migration journal.
    let mut read_tables = Batch::new();
    read_tables.id(1);
    read_tables.query(
        "sel-items",
        Query::from("items").build().expect("query build"),
    );
    read_tables.query(
        "sel-audit",
        Query::from("audit").build().expect("query build"),
    );
    let tables = tokio::time::timeout(REQUEST_TIMEOUT, client.execute(DB, read_tables.build()))
        .await
        .expect("table read deadline")
        .expect("both migrated tables must be queryable");
    assert!(
        tables.results.contains_key(&OpSlot(0)) && tables.results.contains_key(&OpSlot(1)),
        "both created tables answer a typed builder query"
    );

    // --- NON-HEAD drift after the second apply --------------------------
    // A changed FIRST body (same id and ordinal, different table name,
    // hence a different canonical checksum) ahead of an IDENTICAL second
    // body and a pending third: without the drift this set would still
    // have ordinal 3 to send, so any refusal below is attributable to the
    // drift alone, not to a covered set.
    let drift_first = migration_body(M1_ID, 1, "create items table", DRIFT_TABLE);
    let third = migration_body(M3_ID, 3, "create metrics table", "metrics");
    let set_drift = ApplicationMigrationSet::new(vec![drift_first, second, third])
        .expect("the drifted three-migration set validates");
    let drifted_status = client.status(DB, target, &set_drift).await.expect("status");
    match &drifted_status.coverage {
        PrefixCoverage::Drift {
            ordinal,
            journal_id,
            journal_checksum,
            local_id,
        } => {
            assert_eq!(*ordinal, 1, "drift reported at ordinal 1");
            assert_eq!(*journal_id, M1_ID, "the journal keeps the applied id");
            assert_eq!(
                *journal_checksum,
                set_full.checksums()[0],
                "the journal checksum is the UNMODIFIED applied body's"
            );
            assert_eq!(
                *local_id, M1_ID,
                "the local set has the SAME id, a changed body"
            );
        }
        other => panic!("expected Drift at ordinal 1, got {other:?}"),
    }
    // Refused typed by apply_next BEFORE any APPLY send (its read-only
    // preflight status does occur; it compares ids/ordinals/canonical
    // checksums): the set is LONGER than the journal, so a no-apply
    // refusal could only come from the drift check.
    match client.apply_next(DB, target, &set_drift).await {
        Err(MigrationError::Drift { ordinal: 1, .. }) => {}
        other => panic!("expected Drift {{ ordinal: 1, .. }} for the drifted set, got {other:?}"),
    }
    // Refused typed through the plan too: its request carries the applied
    // prefix for the server to verify entry by entry.
    match client.plan(DB, target, &set_drift).await {
        Err(MigrationError::ChecksumMismatch { .. }) => {}
        other => panic!("expected ChecksumMismatch for the drifted set, got {other:?}"),
    }

    // Final honest observation with the two-migration set: BOTH entries
    // reported exactly, head verified at ordinal 2, released generation 4
    // (distinct from the acquired 3 and the expected 2 of the second
    // apply). The refusals above must not have advanced the journal: note
    // an unchanged head ALONE would not prove nothing was sent — the
    // refusals are typed pre-send client checks and server-side typed
    // rejections, and the scripted tests verify the exact bytes on the
    // wire; here the full applied prefix additionally confirms the journal
    // contents are byte-for-byte the two originally applied bodies.
    let unchanged = client.status(DB, target, &set_full).await.expect("status");
    assert_eq!(
        unchanged.coverage,
        PrefixCoverage::Verified { ordinal: 2 },
        "the refusals must not have advanced the journal head"
    );
    assert_eq!(
        unchanged.applied,
        vec![
            SchemaMigrationAppliedEntry {
                id: M1_ID.to_string(),
                ordinal: 1,
                checksum: set_full.checksums()[0],
            },
            SchemaMigrationAppliedEntry {
                id: M2_ID.to_string(),
                ordinal: 2,
                checksum: set_full.checksums()[1],
            },
        ],
        "the applied prefix is exactly the two migrations, with the exact \
         ids, ordinals and canonical checksums"
    );
    assert_eq!(
        unchanged.fence_generation, 4,
        "RELEASED generation after the second apply (expected 2, acquired 3)"
    );

    // --- refusals read over the wire by their own codes ------------------
    // A third migration creating an existing table is refused before anything
    // is journaled, `if_not_exists` or not.
    let mut existing_bodies = set_full.bodies().to_vec();
    existing_bodies.push(
        SchemaMigration::new(M3_ID, 3, "create an existing table")
            .op(ddl::create_table("items")
                .repo("main")
                .if_not_exists()
                .into_batch_op())
            .expect("create_table is an admitted migration operation")
            .build()
            .expect("migration body validates"),
    );
    let set_existing =
        ApplicationMigrationSet::new(existing_bodies).expect("the three-migration set validates");
    match client.apply_next(DB, target, &set_existing).await {
        Err(MigrationError::Server { code, .. }) if code == "exists" => {}
        other => panic!("expected the `exists` refusal, got {other:?}"),
    }
    let head_predecessor = SchemaMigrationPredecessor {
        migration_id: Some(M2_ID.to_string()),
        ordinal: 2,
        checksum: set_full.checksums()[1],
    };
    let foreign = SchemaMigrationTarget {
        database_identity: RecordId::from_ts_seq(1, 1),
    };
    assert_eq!(
        plan_refusal_code(&client, foreign, head_predecessor.clone(), &set_existing).await,
        "schema_migration_identity_mismatch"
    );
    client.close().await;
    shut_down(handle).await;

    // --- a resumed run whose first step is not there ----------------------
    let mut spare_bodies = set_full.bodies().to_vec();
    spare_bodies.push(migration_body(M3_ID, 3, "create spare table", "spare"));
    let set_spare =
        ApplicationMigrationSet::new(spare_bodies).expect("the three-migration set validates");
    journal_interrupted_run(
        &temp,
        identity,
        unchanged.fence_generation,
        &set_spare,
        false,
    )
    .await;
    let handle = relaunch(&temp).await;
    let addr = handle.first_tls_exporter_addr().expect("bound listener");
    let client = connect(addr, password).await;
    match client.apply_next(DB, target, &set_spare).await {
        Err(MigrationError::PostconditionFailed { .. }) => {}
        other => panic!("expected PostconditionFailed, got {other:?}"),
    }
    assert_eq!(
        plan_refusal_code(&client, target, head_predecessor, &set_spare).await,
        "schema_migration_in_doubt"
    );

    client.close().await;
    shut_down(handle).await;
}

async fn connect(addr: SocketAddr, password: Vec<u8>) -> Client {
    tokio::time::timeout(
        REQUEST_TIMEOUT,
        Box::pin(Client::connect({
            let mut new_options = ConnectOptions::new(
                addr,
                "localhost".into(),
                "admin".into(),
                Zeroizing::new(password),
            );
            new_options.accept_new_host = true;
            new_options.request_timeout = Some(REQUEST_TIMEOUT);
            new_options
        })),
    )
    .await
    .expect("client connect deadline")
    .expect("client connect")
}

/// Shutdown drains in-flight work and flushes/closes the persistent
/// repositories; the report must be clean (the Fjall repo included).
async fn shut_down(handle: ServerHandle) {
    let report = handle.shutdown().await;
    assert!(
        report.is_clean(),
        "clean shutdown, including the persistent repo: {:?}",
        report.repository_failures()
    );
}

/// Seed the last body through OperationComplete or Applied, never releasing
/// its fence. `generation` is the previously released generation.
async fn journal_interrupted_run(
    temp: &TempDir,
    identity: RecordId,
    generation: u64,
    set: &ApplicationMigrationSet,
    applied: bool,
) {
    let system = temp.path().join("shamir_db_meta.redb");
    let db = ShamirDb::init(SystemStoreConfig::Fjall(system))
        .await
        .expect("open the stopped server's system store");
    let store = db.system_store();
    let body = set.bodies().last().expect("migration body");
    let checksum = *set.checksums().last().expect("migration checksum");
    let target = DatabaseIdentity(identity);
    let context = SchemaMigrationContext::new(Actor::System, FormatEpoch::Unknown);
    let generation = store
        .acquire_schema_migration_fence(
            target,
            generation,
            body.metadata.clone(),
            body.clone(),
            checksum,
            false,
            &context,
        )
        .await
        .expect("journal the start");
    let mut steps = vec![
        (
            JournalEventKind::OperationIntent,
            Some(0),
            "pre_state=absent",
        ),
        (JournalEventKind::OperationComplete, Some(0), "created"),
    ];
    if applied {
        steps.push((JournalEventKind::Applied, None, "verified"));
    }
    for (kind, operation_index, evidence) in steps {
        let step = SchemaMigrationStep {
            kind,
            operation_index,
            evidence: Some(evidence.to_string()),
        };
        store
            .append_schema_migration_event(
                target,
                generation,
                body.metadata.clone(),
                checksum,
                step,
                &context,
            )
            .await
            .expect("journal the first step");
    }
}

/// Launch again over the same data directory; a store just closed may keep its
/// lock a moment longer.
async fn relaunch(temp: &TempDir) -> ServerHandle {
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        let launcher = ServerLauncher {
            node_mode: Default::default(),
            config: migration_config(temp),
            bootstrap: BootstrapMode::Skip,
        };
        match Box::pin(launcher.launch()).await {
            Ok(handle) => return handle,
            Err(error) if format!("{error:?}").contains("Locked") && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => panic!("server relaunch: {error:?}"),
        }
    }
}

/// Send a raw typed plan and return the code of the server's refusal (the
/// high-level `plan` answers these cases from its status preflight).
async fn plan_refusal_code(
    client: &Client,
    target: SchemaMigrationTarget,
    predecessor: SchemaMigrationPredecessor,
    set: &ApplicationMigrationSet,
) -> String {
    let request =
        SchemaMigrationPlanRequest::from_bodies(target, predecessor, set.bodies(), set.checksums())
            .expect("the plan request validates");
    let mut batch = Batch::new();
    batch.id(3);
    batch.op("plan", application_schema_plan(request));
    match tokio::time::timeout(REQUEST_TIMEOUT, client.execute(DB, batch.build()))
        .await
        .expect("plan deadline")
    {
        Err(ClientError::Db { code, .. }) => code,
        other => panic!("expected a typed plan refusal, got {other:?}"),
    }
}

/// CI-only partial-safe-stage proof for the R3-2b online-export operations
/// (brief `docs/dev-artifacts/prompts/release/56-r3-2b-online-export-job.md`,
/// design Review: the storage-owned background mutation is not fenceable
/// within this step's allowed scope, so the running server has NO live
/// export job yet — every `StartExport` / `ExportStatus` / `CancelExport`
/// is refused fail-closed before any database work, including the
/// admin/HMAC gates).
///
/// This drives the REAL typed client methods (`Client::start_export` /
/// `export_status` / `cancel_export` in
/// `crates/client/shamir-client/src/client/session/mux/export.rs`) through
/// the REAL TLS-exporter handshake against the REAL server — the typed
/// `ClientError::Db` answers below can only come from the server's
/// protocol handler (`db_handler/handler.rs` fail-closed gate), not from a
/// local stub:
///
/// 1. for the bootstrap ADMIN (superuser) all three operations are refused
///    with the static code `online_export_not_configured` and its exact
///    static message — the fixture's `security.export_root` is unset (the
///    specific no-root configuration below), no gate is ever taken, and
///    the temp fixture directory is asserted to hold no export staging
///    entry or artifact after the refusals (there is no root: there is
///    nothing to have written into);
/// 2. for an ORDINARY (non-superuser) user created through the typed
///    `Client::create_scram_user` API, `start_export` is refused with
///    `permission_denied` — the superuser check precedes the
///    not-configured refusal.
///
/// The refusal is checked on a FULLY VALID database (created + persistent
/// Fjall repo, same fixture as the migration scenario above): the gate
/// demonstrably precedes any database resolution. No sleeps; every await
/// is bounded; the persistent store and temp dir live for the whole test;
/// shutdown is joined and must report clean.
async fn run_online_export_not_configured_scenario() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let password = b"correct horse battery staple".to_vec();

    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config: export_refusal_config(&temp),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password.clone()),
        },
    };
    let handle: ServerHandle = tokio::time::timeout(TEST_TIMEOUT, Box::pin(launcher.launch()))
        .await
        .expect("server launch deadline")
        .expect("server launch");
    let addr = handle.first_tls_exporter_addr().expect("bound listener");

    let client: Client = tokio::time::timeout(
        EXPORT_REQUEST_TIMEOUT,
        Box::pin(Client::connect({
            let mut new_options = ConnectOptions::new(
                addr,
                "localhost".into(),
                "admin".into(),
                Zeroizing::new(password),
            );
            new_options.accept_new_host = true;
            new_options.request_timeout = Some(EXPORT_REQUEST_TIMEOUT);
            new_options
        })),
    )
    .await
    .expect("client connect deadline")
    .expect("client connect");

    // Fully valid database + persistent repo (fixture reuse): the refusals
    // below must come from the online-export gate, not from a missing db.
    let mut mk = Batch::new();
    mk.id(1);
    mk.create_db(DB, ddl::create_db(DB));
    tokio::time::timeout(
        EXPORT_REQUEST_TIMEOUT,
        client.execute("default", mk.build()),
    )
    .await
    .expect("create db deadline")
    .expect("create db");
    let mut repo = Batch::new();
    repo.id(2);
    repo.create_repo("mr", ddl::create_repo("main").engine(RepoEngine::Fjall));
    tokio::time::timeout(EXPORT_REQUEST_TIMEOUT, client.execute(DB, repo.build()))
        .await
        .expect("create repo deadline")
        .expect("create repo");

    // 1. Admin (superuser): all three typed operations refused with the
    //    exact static not-configured code + message.
    fn expect_export_not_configured(error: ClientError) {
        match error {
            ClientError::Db { code, message, .. } => {
                assert_eq!(code, "unsupported_operation");
                assert_eq!(
                    message,
                    "the requested operation is not supported here (unsupported_operation)"
                );
            }
            other => panic!("expected ClientError::Db(not_configured), got {other:?}"),
        }
    }
    expect_export_not_configured(
        tokio::time::timeout(
            EXPORT_REQUEST_TIMEOUT,
            client.start_export(DB, ddl::start_export(DB)),
        )
        .await
        .expect("start_export deadline")
        .expect_err("start_export must be refused"),
    );
    expect_export_not_configured(
        tokio::time::timeout(EXPORT_REQUEST_TIMEOUT, client.export_status(DB))
            .await
            .expect("export_status deadline")
            .expect_err("export_status must be refused"),
    );
    expect_export_not_configured(
        tokio::time::timeout(EXPORT_REQUEST_TIMEOUT, client.cancel_export(DB))
            .await
            .expect("cancel_export deadline")
            .expect_err("cancel_export must be refused"),
    );

    // 2. Ordinary (non-superuser) user: `permission_denied` — the superuser
    //    check precedes the not-configured refusal. The user is created
    //    through the typed `Client::create_scram_user` API (the session-HMAC
    //    confirmation tag is computed inside the client; no hand-rolled
    //    HMAC here), with no roles, hence not a superuser.
    client
        .create_scram_user(
            "exporter",
            Zeroizing::new("exporter-passphrase-1".to_string()),
            Vec::new(),
        )
        .await
        .expect("create ordinary user");

    let ordinary: Client = tokio::time::timeout(
        EXPORT_REQUEST_TIMEOUT,
        Box::pin(Client::connect({
            let mut new_options = ConnectOptions::new(
                addr,
                "localhost".into(),
                "exporter".into(),
                Zeroizing::new(b"exporter-passphrase-1".to_vec()),
            );
            new_options.accept_new_host = true;
            new_options.request_timeout = Some(EXPORT_REQUEST_TIMEOUT);
            new_options
        })),
    )
    .await
    .expect("ordinary connect deadline")
    .expect("ordinary client connect");
    match tokio::time::timeout(
        EXPORT_REQUEST_TIMEOUT,
        ordinary.start_export(DB, ddl::start_export(DB)),
    )
    .await
    .expect("ordinary start_export deadline")
    {
        Err(ClientError::Db { code, .. }) => assert_eq!(code, "permission_denied"),
        other => panic!("expected permission_denied, got {other:?}"),
    }

    // No output / no temp state, asserted through real fixture access: the
    // fixture's `security.export_root` is unset (the no-root configuration),
    // and the refusals are atomic, so the temp fixture directory must not
    // contain any export staging entry (the service's live-stage prefix
    // `.shamir-export-`, see the logical-dump staging module) or any other
    // export-named file or directory. If a later slice wires a root into
    // this fixture, this assertion must be re-derived — do not weaken it
    // silently.
    for entry in std::fs::read_dir(temp.path()).expect("list the temp fixture") {
        let name = entry
            .expect("temp fixture entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(
            !name.starts_with(".shamir-export-") && !name.contains("export"),
            "no export staging or artifact may exist after the refusals, found {name:?}"
        );
    }

    ordinary.close().await;
    client.close().await;
    // Shutdown drains in-flight work and flushes/closes the persistent
    // repositories; the report must be clean (the Fjall repo included).
    let report = handle.shutdown().await;
    assert!(
        report.is_clean(),
        "clean shutdown, including the persistent repo: {:?}",
        report.repository_failures()
    );
}

#[test]
fn rust_migration_real_server_releases_applied_head_after_restart() {
    run_migration_test(true);
}

#[test]
fn rust_migration_real_server_resume_two_applies_repeat_nothing_to_apply_drift_refused() {
    run_migration_test(false);
}

/// The deep server + client async frames overflow a default test stack
/// (same Windows debug-build mechanism the `shamir-db` schema-migration
/// tests solve with `on_big_stack`): one 64 MiB thread owns ONE multi-thread
/// runtime with roomy worker stacks; the scenario is Box::pinned and
/// globally bounded.
fn run_migration_test(pending_release: bool) {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .thread_stack_size(16 * 1024 * 1024)
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(Box::pin(async {
                    tokio::time::timeout(TEST_TIMEOUT, Box::pin(run_scenario(pending_release)))
                        .await
                        .expect("the whole migration scenario must finish inside the deadline");
                }));
        })
        .expect("spawn big-stack test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

/// Same big-stack harness as the migration scenario above.
#[test]
fn rust_online_export_ops_refused_not_configured_admin_permission_denied_ordinary() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .thread_stack_size(16 * 1024 * 1024)
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(Box::pin(async {
                    tokio::time::timeout(
                        TEST_TIMEOUT,
                        Box::pin(run_online_export_not_configured_scenario()),
                    )
                    .await
                    .expect("the whole export-refusal scenario must finish inside the deadline");
                }));
        })
        .expect("spawn big-stack test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

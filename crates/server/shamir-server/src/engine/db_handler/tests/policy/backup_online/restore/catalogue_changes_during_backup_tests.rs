//! Catalogue changes made while the real protocol copies: what a backup would
//! copy only in part is refused, the rest restores.

use std::cell::Cell;
use std::sync::Arc;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::index2_backfill_hook::BackfillPauseHook;
use shamir_db::engine::table::TableManager;
use shamir_db::engine::validator::WriteOp;
use shamir_db::{DbError, ShamirDb};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::{self, doc};
use shamir_query_builder::{
    apply_application_schema_migration, ddl, BatchRequest, SchemaMigration,
};
use shamir_query_types::admin::types::schema_migration::{
    canonical_body_checksum_with, MigrationDictionaries, PinnedFieldDictionary,
    SchemaMigrationApplyRequest, SchemaMigrationPredecessor, SchemaMigrationSubmission,
    SchemaMigrationTarget,
};
use shamir_query_types::batch::BatchOp;
use shamir_types::access::Actor;

use super::dropped_during_backup_tests::{back_up, restore_and_boot, rows};
use super::fixture::{bounded, insert_row_in, name_scope, on_big_stack, Fixture};
use crate::backup_online::{EngineBackupPort, PortRunState};
use crate::sync::durability::backup::online::progress::CancelFlag;
use crate::sync::durability::backup::online::wal_capture::{OnlineBackupPort, PortError};

/// The wire code a DDL batch is refused with.
fn refusal(fixture: &Fixture, batch: &Batch) -> Option<String> {
    let request = batch.try_build().expect("batch");
    let error = fixture
        .runtime
        .block_on(bounded("ddl", fixture.db.execute("app", &request)))
        .expect_err("refused while a backup runs");
    error.code().map(str::to_string)
}

fn is_conflict<T>(result: Result<T, DbError>) -> bool {
    matches!(result, Err(DbError::Conflict(_)))
}

/// Everything that changes the catalogue and a repository together.
fn assert_refused(fixture: &Fixture) {
    let db = &fixture.db;
    let ops = || vec![WriteOp::Insert];
    fixture.runtime.block_on(async {
        assert!(is_conflict(
            db.rename_repo_as("app", "main", "other", Actor::System)
                .await
        ));
        assert!(is_conflict(db.rename_db("app", "elsewhere").await));
        assert!(is_conflict(
            db.bind_validator("app", "main", "extra", "none", ops(), 1500)
                .await
        ));
        assert!(is_conflict(
            db.unbind_validator("app", "main", "extra", "none").await
        ));
    });

    let (resolver, scope) = fixture
        .runtime
        .block_on(name_scope(db, "app", "main"))
        .expect("field scope");
    let rule = || {
        ddl::field(["name"])
            .string()
            .build(resolver.as_ref())
            .expect("rule")
    };
    let mut set = Batch::new();
    set.id(1);
    set.scopes([scope.clone()]);
    set.set_table_schema("set", ddl::set_table_schema("extra").rules(vec![rule()]));
    assert_eq!(refusal(fixture, &set).as_deref(), Some("tx_conflict"));
    let mut create = Batch::new();
    create.id(2);
    create.scopes([scope.clone()]);
    create.create_table("typed", ddl::create_table("typed").schema(vec![rule()]));
    assert_eq!(refusal(fixture, &create).as_deref(), Some("tx_conflict"));
    let drop_index = ddl::drop_index("ix_name", "extra")
        .hmac("test")
        .build()
        .expect("drop index");
    let rename_index = ddl::rename_index("extra", "ix_name", "ix_other").build();
    for (id, operation) in [
        (3, sorted_index("sx", resolver.as_ref())),
        (4, drop_index),
        (5, rename_index),
    ] {
        let mut batch = Batch::new();
        batch.id(id);
        batch.scopes([scope.clone()]);
        batch.op("index", operation);
        assert_eq!(refusal(fixture, &batch).as_deref(), Some("tx_conflict"));
    }
}

fn sorted_index(name: &str, resolver: &dyn FieldResolver) -> BatchOp {
    ddl::create_index(name, "extra")
        .field("name")
        .sorted()
        .build(resolver)
        .expect("index")
}

/// Create the sorted index `name` on `app/main.extra`.
fn create_sorted_index(fixture: &Fixture, name: &str) -> BatchRequest {
    let (resolver, scope) = fixture
        .runtime
        .block_on(name_scope(&fixture.db, "app", "main"))
        .expect("field scope");
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch.op("index", sorted_index(name, resolver.as_ref()));
    batch.try_build().expect("batch")
}

fn extra_table(fixture: &Fixture, db: &ShamirDb) -> TableManager {
    fixture
        .runtime
        .block_on(bounded("table", async {
            db.get_db("app")
                .expect("app")
                .get_table("main", "extra")
                .await
        }))
        .expect("table")
}

#[test]
fn a_backup_refuses_what_it_would_copy_in_part_and_restores_the_rest() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        fixture
            .runtime
            .block_on(bounded(
                "row",
                insert_row_in(&fixture.db, "app", "main", "extra", "kept"),
            ))
            .expect("row");
        let request = create_sorted_index(&fixture, "ix_name");
        fixture
            .runtime
            .block_on(bounded("index", fixture.db.execute("app", &request)))
            .expect("index");
        let ran = Cell::new(false);
        let snapshot = back_up(&fixture, || {
            assert_refused(&fixture);
            // A new table and a new repository are not refused.
            fixture.runtime.block_on(async {
                let db = &fixture.db;
                db.add_table("app", "main", "plain", false)
                    .await
                    .expect("create table");
                let factory = BoxRepoFactory::fjall_raw(fixture.workspace.join("repos/late"));
                db.add_repo("app", RepoConfig::new("late", factory))
                    .await
                    .expect("create repository");
            });
            ran.set(true);
        });
        assert!(ran.get());

        let (report, db) = restore_and_boot(&fixture, &snapshot);
        // The new table is there and empty; the new repository is left out.
        assert_eq!(rows(&fixture, &db, "app", "main", "extra"), ["kept"]);
        assert!(rows(&fixture, &db, "app", "main", "plain").is_empty());
        let extra = extra_table(&fixture, &db);
        fixture.runtime.block_on(async {
            assert!(extra.any_index_exists("ix_name").await);
            assert!(!extra.any_index_exists("sx").await);
        });
        drop(extra);
        let app = db.get_db("app").expect("app");
        assert!(!app.has_table("main", "typed"));
        assert!(!app.has_repo("late"));
        assert!(report
            .excluded_repositories
            .contains(&"app/late".to_string()));
        drop(app);
        drop(db);
        drop(fixture);
    })
    .expect("test thread");
}

/// A migration that creates a unique index on `app/main.extra`.
fn apply_unique_index(fixture: &Fixture, db: &ShamirDb) -> Result<(), Option<String>> {
    let (resolver, _) = fixture
        .runtime
        .block_on(name_scope(db, "app", "main"))
        .expect("field scope");
    let index = ddl::create_index("ux_name", "extra")
        .field("name")
        .unique()
        .build(resolver.as_ref())
        .expect("index");
    let body = SchemaMigration::new("unique-001", 1, "unique index")
        .op(index)
        .expect("typed create-index operation is admitted")
        .build()
        .expect("migration body");
    let mut pinned = PinnedFieldDictionary::new();
    let name = resolver.field("name").expect("field id");
    pinned.insert(name, "name").expect("pin");
    let mut dictionaries = MigrationDictionaries::new();
    dictionaries.pin("main", pinned);
    let checksum = canonical_body_checksum_with(&body, &dictionaries).expect("canonical body");
    let identity = fixture
        .runtime
        .block_on(db.system_store().schema_migration_identity("app"))
        .expect("identity");
    let mut batch = Batch::new();
    batch.op(
        "apply",
        apply_application_schema_migration(SchemaMigrationApplyRequest {
            protocol_version: 1,
            target: SchemaMigrationTarget {
                database_identity: identity.0,
            },
            expected_predecessor: SchemaMigrationPredecessor {
                migration_id: None,
                ordinal: 0,
                checksum: [0; 32],
            },
            expected_fence_generation: 0,
            migration: SchemaMigrationSubmission::new(&body, checksum),
        }),
    );
    let request = batch.try_build().expect("batch");
    fixture
        .runtime
        .block_on(bounded("apply", db.execute("app", &request)))
        .map(drop)
        .map_err(|error| error.code().map(str::to_string))
}

/// A second row with the name of the first one.
fn insert_duplicate(fixture: &Fixture, db: &ShamirDb) {
    let (resolver, scope) = fixture
        .runtime
        .block_on(name_scope(db, "app", "main"))
        .expect("field scope");
    let row = write::Insert::with_repo("main", "extra")
        .row(doc().set("name", "kept").expect("literal field"))
        .build(resolver.as_ref())
        .expect("insert");
    let mut batch = Batch::new();
    batch.transactional();
    batch.scopes([scope]);
    batch.insert("duplicate", row);
    // The refusal shows in the rows read after it.
    let _ = fixture
        .runtime
        .block_on(bounded("duplicate", db.execute("app", &batch.build())));
}

#[test]
fn a_migration_index_is_refused_during_a_backup_and_whole_on_the_copy() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        fixture
            .runtime
            .block_on(bounded(
                "row",
                insert_row_in(&fixture.db, "app", "main", "extra", "kept"),
            ))
            .expect("row");
        let snapshot = back_up(&fixture, || {
            assert_eq!(
                apply_unique_index(&fixture, &fixture.db),
                Err(Some("tx_conflict".to_string()))
            );
        });

        // The copy does not call the migration applied, so it applies here.
        let (_, db) = restore_and_boot(&fixture, &snapshot);
        apply_unique_index(&fixture, &db).expect("applies on the copy");
        insert_duplicate(&fixture, &db);
        assert_eq!(rows(&fixture, &db, "app", "main", "extra"), ["kept"]);
        drop(db);
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn a_cancelled_backup_stops_waiting_for_the_data() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        // A migration run keeps step A waiting. (Another backup's hold would
        // not: backups share the data.)
        let run = fixture
            .db
            .hold_off_backup_as_migration_for_test()
            .expect("no backup runs");
        let cancel = CancelFlag::default();
        cancel.cancel();
        let state = Arc::new(PortRunState::new());
        let port = EngineBackupPort::new(
            Arc::clone(&fixture.db),
            fixture.workspace.clone(),
            fixture.runtime.handle().clone(),
            Arc::clone(&state),
        )
        .with_cancel(cancel);
        assert!(matches!(
            port.catalogue(),
            Err(PortError::ChangesRunning { .. })
        ));
        // No snapshot was taken, so nothing counts as created since it.
        let three = || ["app/main", "app/x", "app/y"].map(String::from).to_vec();
        assert_eq!(state.created_since_snapshot(three), 0);
        drop(port);
        drop(run);

        // With the run over, step A takes its snapshot of the one repository.
        let state = Arc::new(PortRunState::new());
        let port = EngineBackupPort::new(
            Arc::clone(&fixture.db),
            fixture.workspace.clone(),
            fixture.runtime.handle().clone(),
            Arc::clone(&state),
        );
        port.catalogue().expect("nothing left to wait for");
        assert_eq!(state.created_since_snapshot(three), 2);
        drop(port);
        drop(fixture);
    })
    .expect("test thread");
}

/// An index being built is registered before its entries are written, outside
/// the barrier that seals the repository: the backup waits for the build.
#[test]
fn a_backup_waits_for_an_index_build_under_way() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        fixture
            .runtime
            .block_on(bounded(
                "row",
                insert_row_in(&fixture.db, "app", "main", "extra", "kept"),
            ))
            .expect("row");
        let table = extra_table(&fixture, &fixture.db);
        let hook = Arc::new(BackfillPauseHook::new());
        table.set_create_sorted_index_backfill_hook(Some(Arc::clone(&hook)));
        let request = create_sorted_index(&fixture, "sx");
        let db = Arc::clone(&fixture.db);
        let build = fixture
            .runtime
            .spawn(async move { db.execute("app", &request).await });
        fixture
            .runtime
            .block_on(bounded("build parked", hook.wait_until_parked()));

        let cancel = CancelFlag::default();
        cancel.cancel();
        let port = EngineBackupPort::new(
            Arc::clone(&fixture.db),
            fixture.workspace.clone(),
            fixture.runtime.handle().clone(),
            Arc::new(PortRunState::new()),
        )
        .with_cancel(cancel);
        assert!(matches!(
            port.catalogue(),
            Err(PortError::ChangesRunning { .. })
        ));

        hook.release();
        fixture
            .runtime
            .block_on(bounded("build", build))
            .expect("build task")
            .expect("index built");
        drop(port);
        drop(table);
        drop(fixture);
    })
    .expect("test thread");
}

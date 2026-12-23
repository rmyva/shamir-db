//! Function and validator artifacts inside an application schema migration.

use shamir_client::builder::ddl;
use shamir_client::builder::FilterValue;
use shamir_client::builder::SchemaMigration;
use shamir_client::schema_migration::{
    ApplicationMigrationSet, MigrationError, SchemaMigrationTarget,
};
use shamir_client::{Client, QueryValue};
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;

use super::fixture::{assert_refused, module_returning, run_as, Fixture, TABLE};

/// The mismatch echo names the serving database identity.
async fn serving_target(
    client: &Client,
    db: &str,
    set: &ApplicationMigrationSet,
) -> SchemaMigrationTarget {
    let probe = client
        .status(
            db,
            SchemaMigrationTarget {
                database_identity: RecordId::from_ts_seq(1, 1),
            },
            set,
        )
        .await
        .expect("status");
    SchemaMigrationTarget {
        database_identity: probe.reported_target.database_identity,
    }
}

fn assert_needs_superuser<T: std::fmt::Debug>(result: Result<T, MigrationError>) {
    match result {
        Err(MigrationError::Server { code, .. }) => assert_eq!(code, "permission_denied"),
        other => panic!("expected `permission_denied`, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn database_manager_migrates_tables_but_cannot_touch_server_code() {
    let fixture = Fixture::boot("managermig").await;
    let (manager, principal) = fixture.ordinary_user().await;
    for resource in [
        ddl::res::database(&fixture.db),
        ddl::res::store(&fixture.db, "main"),
    ] {
        fixture
            .client
            .chown(&fixture.db, resource, principal)
            .await
            .expect("hand the database and its repo to the manager");
    }

    let tables = SchemaMigration::new("mig-table", 1, "a table")
        .op(ddl::create_table("audit").repo("main").build())
        .expect("create table is admitted")
        .build()
        .expect("migration body validates");
    let code = SchemaMigration::new("mig-code", 2, "stored code")
        .op(ddl::create_function("managed_fn")
            .wasm(module_returning(b"\xa3one"))
            .build()
            .expect("function builder"))
        .expect("create function is admitted")
        .op(ddl::create_validator("shared_guard")
            .wasm(module_returning(b"\xc0"))
            .build()
            .expect("validator builder"))
        .expect("create validator is admitted")
        .build()
        .expect("migration body validates");
    let rename = SchemaMigration::new("mig-rename", 3, "rename server code")
        .op(ddl::rename_validator("shared_guard", "renamed_guard"))
        .expect("rename validator is admitted")
        .build()
        .expect("migration body validates");
    let set = ApplicationMigrationSet::new(vec![tables, code, rename]).expect("migration set");
    let target = serving_target(&manager, &fixture.db, &set).await;

    let applied = manager
        .apply_next(&fixture.db, target, &set)
        .await
        .expect("the manager applies a migration without code");
    assert_eq!(applied.status, "applied");

    assert_needs_superuser(manager.plan(&fixture.db, target, &set).await);
    assert_needs_superuser(manager.apply_next(&fixture.db, target, &set).await);
    assert!(
        fixture
            .client
            .describe_function(&fixture.db, "managed_fn")
            .await
            .is_err(),
        "the refused function must not exist"
    );

    // Nothing was journaled, so a superuser applies the same ordinal afresh.
    let applied = fixture
        .client
        .apply_next(&fixture.db, target, &set)
        .await
        .expect("a superuser applies the code");
    assert_eq!(applied.status, "applied");

    // The function namespace is open, so only the superuser rule stops this.
    assert_needs_superuser(manager.plan(&fixture.db, target, &set).await);
    assert_needs_superuser(manager.apply_next(&fixture.db, target, &set).await);
    // It applies only if the old name is still there.
    let applied = fixture
        .client
        .apply_next(&fixture.db, target, &set)
        .await
        .expect("a superuser renames the validator");
    assert_eq!(applied.status, "applied");

    manager.close().await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_superuser_opens_the_compiler_over_the_network() {
    let fixture = Fixture::boot("compileracl").await;
    let ordinary = fixture.ordinary_client().await;

    // The superuser gate refuses before the tag is checked.
    let open = ddl::chmod(ddl::res::compiler(), 0o777)
        .hmac("00".repeat(32))
        .build()
        .expect("chmod builder");
    assert_refused(
        run_as(&ordinary, &fixture.db, open).await,
        "permission_denied",
    );

    let receipt = fixture
        .client
        .chmod(&fixture.db, ddl::res::compiler(), 0o711)
        .await
        .expect("chmod compiler://");
    assert_eq!(receipt.resource, ddl::res::compiler());
    assert_eq!(receipt.mode, 0o711);

    ordinary.close().await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migration_checks_and_creates_artifacts_over_the_network() {
    let fixture = Fixture::boot("artifactmig").await;
    let module = module_returning(b"\xa3one");
    let body = SchemaMigration::new("mig-artifacts", 1, "stored code")
        .op(ddl::check_function()
            .wasm(module.as_str())
            .build()
            .expect("check builder"))
        .expect("check is admitted")
        .op(ddl::create_function("mig_fn")
            .wasm(module.as_str())
            .build()
            .expect("function builder"))
        .expect("create function is admitted")
        .op(ddl::create_validator("mig_guard")
            .wasm(module_returning(b"\xc0"))
            .build()
            .expect("validator builder"))
        .expect("create validator is admitted")
        .build()
        .expect("migration body validates");
    let set = ApplicationMigrationSet::new(vec![body]).expect("migration set");

    let target = serving_target(&fixture.client, &fixture.db, &set).await;

    let applied = fixture
        .client
        .apply_next(&fixture.db, target, &set)
        .await
        .expect("apply");
    assert_eq!(applied.status, "applied");

    let result = fixture
        .client
        .call(&fixture.db, "main", "mig_fn", Vec::<FilterValue>::new())
        .await
        .expect("call");
    assert_eq!(result, QueryValue::Str("one".into()));
    assert_eq!(
        fixture.admin(ddl::export_function("mig_fn")).await[0],
        DVal::String(module)
    );

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn database_manager_cannot_unbind_a_validator_through_a_migration() {
    let fixture = Fixture::boot("managerunbind").await;
    let (manager, principal) = fixture.ordinary_user().await;
    for resource in [
        ddl::res::database(&fixture.db),
        ddl::res::store(&fixture.db, "main"),
        ddl::res::table(&fixture.db, "main", TABLE),
    ] {
        fixture
            .client
            .chown(&fixture.db, resource, principal)
            .await
            .expect("hand the database, its repo and table to the manager");
    }
    fixture
        .admin(
            ddl::create_validator("guard")
                .wasm(module_returning(b"\xc0"))
                .build()
                .expect("validator builder"),
        )
        .await;
    fixture
        .admin(
            ddl::bind_validator("guard", TABLE)
                .db(fixture.db.as_str())
                .ops([ddl::WriteOp::Insert])
                .build(),
        )
        .await;

    let unbind = SchemaMigration::new("mig-unbind", 1, "drop the guard of a table")
        .op(ddl::unbind_validator("guard", TABLE)
            .db(fixture.db.as_str())
            .build())
        .expect("unbind is admitted")
        .build()
        .expect("migration body validates");
    let set = ApplicationMigrationSet::new(vec![unbind]).expect("migration set");
    let target = serving_target(&manager, &fixture.db, &set).await;

    assert_needs_superuser(manager.plan(&fixture.db, target, &set).await);
    assert_needs_superuser(manager.apply_next(&fixture.db, target, &set).await);
    // Nothing was journaled or removed: a superuser applies the same ordinal.
    let applied = fixture
        .client
        .apply_next(&fixture.db, target, &set)
        .await
        .expect("a superuser unbinds");
    assert_eq!(applied.status, "applied");

    manager.close().await;
    fixture.shutdown().await;
}

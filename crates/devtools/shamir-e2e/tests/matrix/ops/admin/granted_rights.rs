//! What a granted right admits for a non-superuser, directly and through an
//! application schema migration: ownership of a table (`Manage`) for its schema
//! rules and for foreign keys into it, `Execute` on `compiler://` for compiling
//! `shamir` source.

use std::fmt::Debug;

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl::{self, res};
use shamir_client::builder::dict::{Detached, FieldResolver};
use shamir_client::builder::{FilterValue, SchemaMigration};
use shamir_client::schema_migration::{
    ApplicationMigrationSet, MigrationError, SchemaMigrationTarget,
};
use shamir_client::{Client, ClientError, QueryValue};
use shamir_query_types::admin::types::schema_migration::SchemaMigrationBody;
use shamir_query_types::batch::BatchOp;
use shamir_types::access::{principal64, OWNER_SYSTEM};
use shamir_types::types::record_id::RecordId;
use zeroize::Zeroizing;

use crate::common::{boot, create_db_and_items, options, repo_field_dict, Matrix};

const DB: &str = "rights";
const PASSWORD: &str = "a long ordinary pass phrase";
const SOURCE: &str = "@entry procedure answer() -> i64 { return 41; }";
const RUST_SOURCE: &str = "pub fn never_compiled() {}";

/// A new ordinary account and its principal id.
async fn user(admin: &Client, matrix: &Matrix, name: &str) -> (Client, u64) {
    let user_id = admin
        .create_scram_user(name, Zeroizing::new(PASSWORD.to_string()), Vec::new())
        .await
        .expect("create user");
    let principal = principal64(user_id.try_into().expect("16-byte user id"));
    let client = Client::connect({
        let mut new_options = options(matrix.tcp);
        new_options.username = name.into();
        new_options.password = Zeroizing::new(PASSWORD.as_bytes().to_vec());
        new_options
    })
    .await
    .expect("user login");
    (client, principal)
}

/// Hand [`DB`] and its repo to `principal`: the database manager.
async fn make_manager(admin: &Client, principal: u64) {
    for resource in [res::database(DB), res::store(DB, "main")] {
        admin
            .chown(DB, resource, principal)
            .await
            .expect("hand over the database and its repo");
    }
}

async fn run(client: &Client, op: BatchOp) -> Result<(), ClientError> {
    let mut batch = Batch::new();
    batch.id(1);
    batch.op("op", op);
    client.execute(DB, batch.build()).await.map(|_| ())
}

/// [`run`] for an op whose field ids were lowered through `dict`.
async fn run_lowered(
    client: &Client,
    dict: &dyn FieldResolver,
    op: BatchOp,
) -> Result<(), ClientError> {
    let mut batch = Batch::new();
    batch.id(1);
    batch.scope_auto(dict).op("op", op);
    client.execute(DB, batch.build()).await.map(|_| ())
}

fn assert_refused<T: Debug>(result: Result<T, ClientError>, expected: &str) {
    match result {
        Err(ClientError::Db { code, .. }) => assert_eq!(code, expected),
        other => panic!("expected a `{expected}` refusal, got {other:?}"),
    }
}

fn assert_migration_refused<T: Debug>(result: Result<T, MigrationError>, expected: &str) {
    match result {
        Err(MigrationError::Server { code, .. }) => assert_eq!(code, expected),
        other => panic!("expected a `{expected}` refusal, got {other:?}"),
    }
}

async fn refused_at_plan_and_apply(
    client: &Client,
    target: SchemaMigrationTarget,
    set: &ApplicationMigrationSet,
    expected: &str,
) {
    assert_migration_refused(client.plan(DB, target, set).await, expected);
    assert_migration_refused(client.apply_next(DB, target, set).await, expected);
}

/// The mismatch echo names the serving database identity.
async fn serving_target(client: &Client, set: &ApplicationMigrationSet) -> SchemaMigrationTarget {
    let probe = client
        .status(
            DB,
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

/// One migration per entry, ordinals from 1.
fn migration_bodies(bodies: Vec<(&str, Vec<BatchOp>)>) -> Vec<SchemaMigrationBody> {
    bodies
        .into_iter()
        .zip(1..)
        .map(|((id, ops), ordinal)| {
            let mut migration = SchemaMigration::new(id, ordinal, id);
            for op in ops {
                migration = migration.op(op).expect("operation is admitted");
            }
            migration.build().expect("migration body validates")
        })
        .collect()
}

fn migration_set(bodies: Vec<(&str, Vec<BatchOp>)>) -> ApplicationMigrationSet {
    ApplicationMigrationSet::new(migration_bodies(bodies)).expect("migration set")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schema_rules_follow_ownership_of_their_table() {
    let matrix = boot().await;
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&admin, DB).await;
    let (manager, principal) = user(&admin, &matrix, "manager").await;
    make_manager(&admin, principal).await;
    let items = || res::table(DB, "main", "items");
    // Full data rights on the table, not ownership of it.
    admin
        .chmod(DB, items(), 0o777)
        .await
        .expect("open the table's data");

    let dict = repo_field_dict(&admin, DB, "main", &["name"]).await;
    let rule = ddl::field(["name"])
        .string()
        .build(dict.as_ref())
        .expect("rule builds");
    let add = || {
        ddl::add_schema_rule("items")
            .rule(rule.clone())
            .build(&Detached(dict.as_ref()))
            .expect("add builds")
    };
    let remove = || {
        ddl::remove_schema_rule("items", ["name"])
            .build(&Detached(dict.as_ref()))
            .expect("remove builds")
    };
    let clear = || ddl::set_table_schema("items").build();
    run_lowered(&admin, dict.as_ref(), add())
        .await
        .expect("the superuser sets a rule");

    let weaken = || ("weaken", vec![clear()]);
    let set = migration_set(vec![weaken()]);
    let target = serving_target(&manager, &set).await;
    // A rename in the same body does not hide the table from the check.
    let moved = migration_set(vec![(
        "moved",
        vec![
            ddl::rename_table("items", "renamed").build(),
            ddl::set_table_schema("renamed").build(),
        ],
    )]);

    for op in [add(), remove(), clear()] {
        assert_refused(
            run_lowered(&manager, dict.as_ref(), op).await,
            "access_denied",
        );
    }
    refused_at_plan_and_apply(&manager, target, &set, "access_denied").await;
    refused_at_plan_and_apply(&manager, target, &moved, "access_denied").await;

    admin
        .chown(DB, items(), principal)
        .await
        .expect("grant the table");
    for op in [remove(), add(), clear(), add()] {
        run_lowered(&manager, dict.as_ref(), op)
            .await
            .expect("the table's owner changes its rules");
    }
    manager
        .plan(DB, target, &set)
        .await
        .expect("the table's owner plans");

    admin
        .chown(DB, items(), OWNER_SYSTEM)
        .await
        .expect("revoke the table");
    for op in [add(), remove(), clear()] {
        assert_refused(
            run_lowered(&manager, dict.as_ref(), op).await,
            "access_denied",
        );
    }
    refused_at_plan_and_apply(&manager, target, &set, "access_denied").await;

    admin
        .chown(DB, items(), principal)
        .await
        .expect("grant the table again");
    // The refusals journaled nothing: the same ordinal applies afresh.
    let applied = manager
        .apply_next(DB, target, &set)
        .await
        .expect("the table's owner applies");
    assert_eq!(applied.status, "applied");

    // Rules of a table the migration itself creates need no earlier grant.
    let fresh = migration_set(vec![
        weaken(),
        (
            "fresh",
            vec![
                ddl::create_table("audit").repo("main").build(),
                ddl::set_table_schema("audit").build(),
            ],
        ),
    ]);
    let applied = manager
        .apply_next(DB, target, &fresh)
        .await
        .expect("the manager creates a table with rules");
    assert_eq!(applied.status, "applied");

    manager.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compiling_source_follows_the_rights_on_the_compiler() {
    let matrix = boot().await;
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&admin, DB).await;
    let (grantee, principal) = user(&admin, &matrix, "grantee").await;
    let (bystander, _) = user(&admin, &matrix, "bystander").await;
    make_manager(&admin, principal).await;
    // Every request needs `Read` on the database; only the compiler decides here.
    admin
        .chmod(DB, res::database(DB), 0o755)
        .await
        .expect("open the database");

    let check = || {
        ddl::check_function()
            .lang("shamir")
            .source(SOURCE)
            .build()
            .expect("check builds")
    };
    let create = |name: &str| {
        ddl::create_function(name)
            .lang("shamir")
            .source(SOURCE)
            .build()
            .expect("function builds")
    };
    let validator = || {
        ddl::create_validator("guard")
            .source(RUST_SOURCE)
            .build()
            .expect("validator builds")
    };
    let code = || ("code", vec![create("mig_fn")]);
    let set = migration_set(vec![code()]);
    let target = serving_target(&grantee, &set).await;

    for op in [check(), create("answer"), validator()] {
        assert_refused(run(&grantee, op).await, "permission_denied");
    }
    refused_at_plan_and_apply(&grantee, target, &set, "permission_denied").await;

    admin
        .chown(DB, res::compiler(), principal)
        .await
        .expect("grant the compiler");
    run(&grantee, check()).await.expect("check with the right");
    run(&grantee, create("answer"))
        .await
        .expect("create with the right");
    let answer = grantee
        .call(DB, "main", "answer", Vec::<FilterValue>::new())
        .await
        .expect("call");
    assert_eq!(answer, QueryValue::Int(41));
    // The grant is to compile: uploading a module stays with superusers.
    let upload = ddl::create_function("uploaded")
        .wasm("AA==")
        .build()
        .expect("upload builds");
    assert_refused(run(&grantee, upload).await, "permission_denied");
    assert_refused(run(&bystander, check()).await, "permission_denied");

    // Rust source runs on the host: the right does not cover it.
    let rust_check = ddl::check_function()
        .source(RUST_SOURCE)
        .build()
        .expect("check builds");
    let rust_function = || {
        ddl::create_function("native")
            .lang("rust")
            .source(RUST_SOURCE)
            .build()
            .expect("function builds")
    };
    for op in [rust_check.clone(), rust_function(), validator()] {
        assert_refused(run(&grantee, op).await, "permission_denied");
    }
    for op in [rust_check, rust_function(), validator()] {
        let native = migration_set(vec![("native", vec![op])]);
        refused_at_plan_and_apply(&grantee, target, &native, "permission_denied").await;
    }

    let applied = grantee
        .apply_next(DB, target, &set)
        .await
        .expect("apply with the right");
    assert_eq!(applied.status, "applied");

    admin
        .chown(DB, res::compiler(), OWNER_SYSTEM)
        .await
        .expect("revoke the compiler");
    for op in [check(), create("after"), validator()] {
        assert_refused(run(&grantee, op).await, "permission_denied");
    }
    let next = migration_set(vec![code(), ("more", vec![create("more_fn")])]);
    refused_at_plan_and_apply(&grantee, target, &next, "permission_denied").await;

    admin
        .chmod(DB, res::compiler(), 0o701)
        .await
        .expect("open the compiler to everybody");
    run(&bystander, check()).await.expect("check once opened");
    admin
        .chmod(DB, res::compiler(), 0o700)
        .await
        .expect("close the compiler");
    assert_refused(run(&bystander, check()).await, "permission_denied");

    grantee.close().await;
    bystander.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_foreign_key_needs_ownership_of_the_referenced_table() {
    let matrix = boot().await;
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&admin, DB).await;
    for table in ["victim", "bare"] {
        run(&admin, ddl::create_table(table).repo("main").build())
            .await
            .expect("create the referenced table");
    }
    let dict = repo_field_dict(&admin, DB, "main", &["name", "id"]).await;
    run_lowered(
        &admin,
        dict.as_ref(),
        ddl::create_index("victim_id", "victim")
            .field("id")
            .build(&Detached(dict.as_ref()))
            .expect("index builds"),
    )
    .await
    .expect("index the referenced field");
    let (manager, principal) = user(&admin, &matrix, "manager").await;
    make_manager(&admin, principal).await;
    admin
        .chown(DB, res::table(DB, "main", "items"), principal)
        .await
        .expect("hand over the referencing table");

    let reference = |parent: &str| {
        ddl::field(["name"])
            .int()
            .foreign_key(parent, "id")
            .build(dict.as_ref())
            .expect("rule builds")
    };
    let add = |parent: &str| {
        ddl::add_schema_rule("items")
            .rule(reference(parent))
            .build(&Detached(dict.as_ref()))
            .expect("add builds")
    };
    let set_rules = |parent: &str| {
        ddl::set_table_schema("items")
            .rules([reference(parent)])
            .build()
    };
    // Indexed, unindexed and absent tables are refused alike. A migration body
    // cannot carry a foreign key: its canonical encoding admits none.
    for parent in ["victim", "bare", "ghost"] {
        for op in [add(parent), set_rules(parent)] {
            assert_refused(
                run_lowered(&manager, dict.as_ref(), op).await,
                "access_denied",
            );
        }
    }

    admin
        .chown(DB, res::table(DB, "main", "victim"), principal)
        .await
        .expect("grant the referenced table");
    run_lowered(&manager, dict.as_ref(), add("victim"))
        .await
        .expect("the owner of both tables adds the key");

    manager.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn renames_in_a_body_do_not_move_the_check_to_another_table() {
    let matrix = boot().await;
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&admin, DB).await;
    run(&admin, ddl::create_table("victim").repo("main").build())
        .await
        .expect("create the other table");
    let (manager, principal) = user(&admin, &matrix, "manager").await;
    make_manager(&admin, principal).await;
    admin
        .chown(DB, res::table(DB, "main", "items"), principal)
        .await
        .expect("hand over items");
    // Data rights to rename it, not ownership.
    admin
        .chmod(DB, res::table(DB, "main", "victim"), 0o777)
        .await
        .expect("open the other table's data");

    let swap = migration_set(vec![(
        "swap",
        vec![
            ddl::rename_table("items", "spare").build(),
            ddl::rename_table("victim", "items").build(),
            ddl::set_table_schema("items").build(),
        ],
    )]);
    let target = serving_target(&manager, &swap).await;
    refused_at_plan_and_apply(&manager, target, &swap, "access_denied").await;

    // No intent was journaled: the ordinal is still free for another body.
    let own = migration_set(vec![("own", vec![ddl::set_table_schema("items").build()])]);
    let applied = manager
        .apply_next(DB, target, &own)
        .await
        .expect("the manager changes its own table's rules");
    assert_eq!(applied.status, "applied");

    manager.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

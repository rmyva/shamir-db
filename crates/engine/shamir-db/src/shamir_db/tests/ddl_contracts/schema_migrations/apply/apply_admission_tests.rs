//! Server-side tests for the ADMISSION half of application-schema APPLY
//! (R1c step 2b-3a): `Manage` authorization, durable-prefix refusals without
//! writes, per-DDL-target authorization before intent, and follower refusal.
//! Function-family pre-intent coverage lives in the sibling function_family suite.

use base64::Engine as _;
use std::future::Future;
use std::time::Duration;

use shamir_query_builder::ddl::{repl_scope, replication_profile};
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::SchemaMigration;
use shamir_query_builder::{batch::Batch, ddl};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationSubmission,
};
use shamir_query_types::admin::{FieldRuleDto, ReplDirection, ReplMode};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::receipts::{SchemaReceiptDto, TypedReplyDto};
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_query_types::WriteOp;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};

use super::super::helpers::{
    body, checksum_value, checksum_with, dictionaries_with_fields, predecessor, run_plan,
    run_status, wal_patch_journal_row,
};
use super::helpers::{
    apply_request, assert_code, empty_predecessor, grant_other_read_only, identity, journal_rows,
    persistent_owner_db, run_apply, run_apply_as, str_field, submission, submission_with_checksum,
    OWNER,
};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::system_store::{
    DatabaseIdentity, FormatEpoch, JournalEvent, JournalEventKind, NamedJournalBody,
    SchemaMigrationContext, SchemaMigrationStep,
};
use crate::types::value::QueryValue;
use crate::ShamirDb;
use shamir_test_diag::FlakeGuard;

/// Review finding 3 (84-fence-round3): the foreign database that binds the
/// renamed validator.
const FOREIGN: &str = "foreign";
const FOREIGN_REPO: &str = "main";
const FOREIGN_TABLE: &str = "sentinel";
const VALIDATOR: &str = "shared_guard";
const RENAMED: &str = "shared_guard_moved";

/// The same minimal uploaded-module ABI as the validator target-fence
/// fixture; rename fingerprints the stored row, so the artifact only has to
/// compile and persist.
fn wasm(memory_pages: u32) -> String {
    base64::engine::general_purpose::STANDARD.encode(
        wat::parse_str(format!(
            r#"(module
        (memory (export "memory") {memory_pages})
        (func (export "shamir_alloc") (param i32) (result i32) i32.const 1024)
        (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0)
    )"#
        ))
        .unwrap(),
    )
}

/// Indexed 180s timeout around the foreign-fence rename test body: on
/// timeout the test panics and the engine is not reused.
async fn bounded<T>(step: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(180), Box::pin(step))
        .await
        .expect("foreign-fence rename test body timed out")
}

#[tokio::test]
async fn apply_refuses_a_read_only_caller_and_admits_the_owner() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let migration = body("alpha-001", 1);

    // A NON-owner reaching the database through the "other" read bit holds
    // Read but not Manage (Manage is the owner/admin-only class). The
    // admitted half below runs as the owner, never the system actor.
    grant_other_read_only(&db).await;
    let error = run_apply_as(
        &db,
        super::helpers::OTHER,
        apply_request(&target, empty_predecessor(), 0, submission(&migration)),
    )
    .await
    .expect_err("a Read-only caller must be refused");
    assert_code(error, "access_denied");

    // The owner holds Manage and the migration executes.
    db.set_resource_meta(
        &ResourcePath::database("testdb"),
        &ResourceMeta {
            owner: super::helpers::OWNER,
            group: None,
            mode: 0o700,
        },
    )
    .await
    .unwrap();
    let value = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submission(&migration)),
    )
    .await
    .expect("the owner holds Manage and apply is admitted");
    assert_eq!(str_field(&value, "status"), "applied");
}

#[tokio::test]
async fn wrong_predecessor_gap_checksum_mismatch_and_identity_mismatch_are_refused_without_writes()
{
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    db.create_db("other").await.unwrap();
    let foreign = db
        .system_store()
        .schema_migration_identity("other")
        .await
        .unwrap();
    let pristine = journal_rows(&db).await;

    // Wrong predecessor: the journal head is empty, not ghost/1.
    let error = run_apply(
        &db,
        apply_request(
            &target,
            super::helpers::predecessor(Some("ghost"), 1, [1; 32]),
            0,
            submission(&body("alpha-001", 1)),
        ),
    )
    .await
    .expect_err("a stale predecessor must be refused");
    assert_code(error, "schema_migration_predecessor_mismatch");

    // Ordinal gap: the journal continues at ordinal 1.
    let error = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            0,
            submission(&body("alpha-003", 3)),
        ),
    )
    .await
    .expect_err("a gapped ordinal must be refused");
    assert_code(error, "schema_migration_gap");

    // Checksum mismatch: the submitted checksum disagrees with the body.
    let error = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            0,
            submission_with_checksum(&body("alpha-001", 1), [9; 32]),
        ),
    )
    .await
    .expect_err("a wrong client checksum must be refused");
    assert_code(error, "schema_migration_checksum_mismatch");

    // Identity mismatch: the request targets another database's identity.
    let error = run_apply(
        &db,
        apply_request(
            &foreign,
            empty_predecessor(),
            0,
            submission(&body("alpha-001", 1)),
        ),
    )
    .await
    .expect_err("a foreign target must be refused");
    assert_code(error, "schema_migration_identity_mismatch");

    // Not one of the four refusals wrote a journal event.
    assert_eq!(
        journal_rows(&db).await,
        pristine,
        "admission refusals must write nothing"
    );
}

#[tokio::test]
async fn a_body_naming_a_missing_repository_is_refused_before_the_journal_is_touched() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;

    // The repository a body names is knowable at admission: the refusal must
    // happen BEFORE the durable `started` event would strand the journal in
    // the uncertain window.
    let migration = SchemaMigration::new("alpha-ghost", 1, "names a missing repository")
        .op(ddl::create_table("items_1").repo("ghost_repo").build())
        .expect("typed create-table operation is admitted")
        .build()
        .expect("test migration body is valid");

    let pristine = journal_rows(&db).await;
    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submission(&migration)),
    )
    .await
    .expect_err("a missing repository must be refused before any intent");
    let message = error.to_string();
    assert_code(error, "not_found");
    assert!(
        message.contains("alpha-ghost") && message.contains("ghost_repo"),
        "the refusal must name the migration and the missing repository: {message}"
    );
    assert_eq!(
        journal_rows(&db).await,
        pristine,
        "the preflight refusal must not write a started event"
    );
    assert!(db.schema_migration_gate_generation("testdb").is_none());
}

#[tokio::test]
async fn a_ddl_target_the_caller_may_not_touch_stops_the_migration_before_its_intent() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;

    // The fixture already grants [`OWNER`] the store resource (the preflight
    // authorizes CreateTable as `Create` on the store). This test DENIES that
    // specific resource again — the store is owned by another user with no
    // "other" bits — proving §5.2's per-target Create authorization stops the
    // migration even though the caller holds `Manage` on the database.
    db.set_resource_meta(
        &ResourcePath::store("testdb", "main"),
        &ResourceMeta {
            owner: Actor::User(99),
            group: None,
            mode: 0o700,
        },
    )
    .await
    .unwrap();

    let pristine = journal_rows(&db).await;
    let error = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            0,
            submission(&body("alpha-001", 1)),
        ),
    )
    .await
    .expect_err("an unauthorized DDL target must stop the migration");
    assert_code(error, "access_denied");

    // Refused BEFORE the intent: the journal is untouched and the table was
    // never created.
    assert_eq!(
        journal_rows(&db).await,
        pristine,
        "the preflight refusal must not write an intent"
    );
    assert!(!db.get_db("testdb").unwrap().has_table("main", "items_1"));
}

async fn name_in_profile(db: &ShamirDb, profile: &str, table: &str) {
    let mut batch = Batch::new();
    batch.op(
        "profile",
        replication_profile(profile).stream(
            repl_scope("testdb").repo("main").table(table).build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    db.execute("testdb", &batch.try_build().unwrap())
        .await
        .unwrap();
}

fn renames(id: &str, pairs: &[(&str, &str)]) -> SchemaMigrationBody {
    pairs
        .iter()
        .fold(SchemaMigration::new(id, 1, "rename"), |body, (from, to)| {
            body.op(ddl::rename_table(*from, *to).build())
                .expect("typed rename operation is admitted")
        })
        .build()
        .expect("test migration body is valid")
}

/// The rename would be refused during the run and leave the database fenced, so
/// PLAN and a fresh APPLY refuse it, by the name the table bears at that step,
/// and name the holder only to a caller who may list replication.
#[tokio::test]
async fn a_rename_of_a_table_replication_names_refuses_before_any_intent() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    for table in ["items", "other"] {
        db.add_table_as("testdb", "main", table, false, OWNER)
            .await
            .unwrap();
    }
    name_in_profile(&db, "feed", "items").await;
    // A name no table bears yet: the body gives it one.
    name_in_profile(&db, "later", "draft").await;
    let pristine = journal_rows(&db).await;

    let held = renames("held-001", &[("items", "moved")]);
    let apply = |migration: &SchemaMigrationBody| {
        apply_request(&target, empty_predecessor(), 0, submission(migration))
    };
    let unnamed = run_apply(&db, apply(&held)).await.expect_err("held");
    assert!(!unnamed.to_string().contains("feed"), "{unnamed}");
    assert_code(unnamed, "replication_destination_bound");
    let named = run_apply_as(&db, Actor::System, apply(&held))
        .await
        .expect_err("held");
    assert!(named.to_string().contains("feed"), "{named}");

    let followed = renames("held-002", &[("other", "draft"), ("draft", "live")]);
    for migration in [&held, &followed] {
        let error = run_plan(
            &db,
            "testdb",
            empty_predecessor(),
            vec![submission(migration)],
            &target,
        )
        .await
        .expect_err("plan refuses what apply would");
        assert_code(error, "replication_destination_bound");
    }

    assert_eq!(journal_rows(&db).await, pristine, "no journal write");
    assert!(db.schema_migration_gate_generation("testdb").is_none());
    let tables = db.get_db("testdb").unwrap().list_tables("main").unwrap();
    assert!(tables.contains(&"items".to_string()) && tables.contains(&"other".to_string()));
}

/// A RenameValidator whose validator is bound in a FOREIGN database takes
/// that holder's target admission BEFORE any journal write (review finding
/// 3, 84-fence-round3): a foreign RESERVED fence is refused with the
/// foreign target's stable `schema_migration_in_progress` code naming the
/// holder, the serving journal stays pristine (the retry needs no recovery),
/// the validator keeps its id and durable name, and the serving database's
/// own fence stays obtainable. Once the foreign fence clears, the identical
/// request applies and the rename re-keys the bound id.
#[test]
fn a_rename_of_a_validator_bound_in_a_fenced_foreign_database_refuses_before_any_intent() {
    super::super::helpers::on_big_stack(|| bounded(foreign_fenced_validator_rename()));
}

async fn foreign_fenced_validator_rename() {
    let guard = FlakeGuard::with_watchdog(
        "a_rename_of_a_validator_bound_in_a_fenced_foreign_database_refuses_before_any_intent",
        Duration::from_secs(150),
    );
    let (_dir, db) = persistent_owner_db().await;
    guard.mark("serving database ready");
    let target = identity(&db).await;

    // The foreign binding holder: an in-memory repo/table is enough — the
    // durable system journal is shared with `testdb` and is what the
    // no-write assertion reads.
    db.create_db(FOREIGN).await.unwrap();
    db.add_repo(
        FOREIGN,
        RepoConfig::new(FOREIGN_REPO, BoxRepoFactory::in_memory()),
    )
    .await
    .unwrap();
    let mut table = Batch::new();
    table.op(
        "table",
        ddl::create_table(FOREIGN_TABLE).repo(FOREIGN_REPO).build(),
    );
    db.execute(FOREIGN, &table.try_build().unwrap())
        .await
        .unwrap();

    // Server-global validator registration and the foreign-only binding,
    // both through the ordinary wire dispatch (root-principal setup; no
    // fence is held yet).
    super::super::helpers::run_admin_op(
        &db,
        "testdb",
        "validator",
        ddl::create_validator(VALIDATOR)
            .wasm(wasm(2))
            .build()
            .unwrap(),
    )
    .await
    .expect("the fixture validator is registered");
    super::super::helpers::run_admin_op(
        &db,
        "testdb",
        "bind",
        ddl::bind_validator(VALIDATOR, FOREIGN_TABLE)
            .db(FOREIGN)
            .repo(FOREIGN_REPO)
            .ops([WriteOp::Insert])
            .build(),
    )
    .await
    .expect("the fixture binding is created");
    let validator_id = db.validators().id_for_name(VALIDATOR).unwrap();
    let pristine = journal_rows(&db).await;
    guard.mark("validator registered, foreign-bound, journal snapshotted");

    // The foreign migration fence is reserved in this process.
    let gate = db
        .reserve_schema_migration_gate(FOREIGN)
        .expect("the foreign fence is vacant before the test reserves it");

    // The served migration body renames the foreign-bound validator.
    let migration = SchemaMigration::new("ren-001", 1, "renames a foreign-bound validator")
        .op(ddl::rename_validator(VALIDATOR, RENAMED))
        .expect("typed rename-validator operation is admitted")
        .build()
        .expect("test migration body is valid");
    let request = apply_request(&target, empty_predecessor(), 0, submission(&migration));

    let error = run_apply(&db, request.clone())
        .await
        .expect_err("a foreign fenced binding holder must stop the migration");
    let message = error.to_string();
    assert_code(error, "schema_migration_in_progress");
    assert!(
        message.contains(FOREIGN),
        "the refusal must name the fenced binding holder: {message}"
    );

    // Refused BEFORE the intent: the journal is untouched, the validator
    // keeps its id and name, and the serving database's own fence stays
    // obtainable (A is not stranded by the foreign refusal).
    assert_eq!(
        journal_rows(&db).await,
        pristine,
        "the foreign admission refusal must not write a journal event"
    );
    assert_eq!(db.validators().id_for_name(VALIDATOR), Some(validator_id));
    assert_eq!(db.validators().id_for_name(RENAMED), None);
    // The deep case must prove the clean SERVING gate is truly held here:
    // without `.expect` this is a no-op when the gate is stranded by the
    // foreign refusal, silently weakening the no-strand assertion.
    drop(
        db.reserve_schema_migration_gate("testdb")
            .expect("the serving database's own fence stays obtainable after the foreign refusal"),
    );
    guard.mark("serving fence re-reserved and released");

    // With the foreign fence dropped, the identical request executes.
    drop(gate);
    let value = run_apply(&db, request)
        .await
        .expect("the retry after the foreign fence clears must apply");
    assert_eq!(str_field(&value, "status"), "applied");
    assert_eq!(db.validators().id_for_name(VALIDATOR), None);
    assert_eq!(db.validators().id_for_name(RENAMED), Some(validator_id));
    assert!(
        journal_rows(&db).await.len() > pristine.len(),
        "the retry applied the migration"
    );
    guard.mark("retry applied with the foreign fence cleared");
}

#[tokio::test]
async fn a_read_only_follower_node_refuses_apply() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let migration = body("alpha-001", 1);
    let request = apply_request(&target, empty_predecessor(), 0, submission(&migration));

    // The server lowers its node mode once at launch; the engine fails
    // closed even for an otherwise fully authorized owner.
    db.set_node_read_only(true);
    let error = run_apply(&db, request.clone())
        .await
        .expect_err("a follower must refuse apply");
    assert_code(error, "schema_migration_follower_read_only");
    let pristine = journal_rows(&db).await;

    // Back on a primary, the same request executes.
    db.set_node_read_only(false);
    let value = run_apply(&db, request)
        .await
        .expect("a primary admits the same request");
    assert_eq!(str_field(&value, "status"), "applied");
    let after = journal_rows(&db).await;
    assert!(
        after.len() > pristine.len(),
        "the primary applied the migration"
    );
}

// Migrations applied before field ids. Frozen: the encoder of commit
// 282c6e1d3^ computed the checksums; the bytes are the stored named body.
const OLD_DEFAULTS_CHECKSUM: &str =
    "706c680f444522077c942ca6bdfdb9360868bd2efc87708c927668e0fc61a563";
const OLD_DEFAULTS_BODY: &str = "82a86d6574616461746184a26964a76f6c642d303031a76f7264696e616c01ac646973706c61795f6e616d65ac6f6c642064656661756c7473b163616e6f6e6963616c5f76657273696f6e01aa6f7065726174696f6e739282a96f7065726174696f6eac6372656174655f7461626c65a77061796c6f616483ac6372656174655f7461626c65a96f6c645f6974656d73a47265706fa46d61696ea6736368656d619283a47061746891a57469746c65a474797065a6737472696e67a764656661756c74a8756e7469746c656483a47061746891a4626c6f62a474797065a362696ea764656661756c74c40301020382a96f7065726174696f6eaf6164645f736368656d615f72756c65a77061796c6f616483af6164645f736368656d615f72756c65a96f6c645f6974656d73a47265706fa46d61696ea472756c6583a47061746891a474616773a474797065a46c697374a764656661756c7492a36e6577a56472616674";
const OLD_CONSTRAINTS_CHECKSUM: &str =
    "a671f820c031275b4165bf728d36ca72741661db6ec7f0185efa05a7fd4bde28";
const OLD_CONSTRAINTS_BODY: &str = "82a86d6574616461746184a26964a76f6c642d303031a76f7264696e616c01ac646973706c61795f6e616d65ac6f6c642064656661756c7473b163616e6f6e6963616c5f76657273696f6e01aa6f7065726174696f6e739182a96f7065726174696f6eac6372656174655f7461626c65a77061796c6f616483ac6372656174655f7461626c65a96f6c645f6368696c64a47265706fa46d61696ea6736368656d619483a47061746891a9706172656e745f6964a474797065a3696e74ab666f726569676e5f6b657983a97265665f7461626c65aa6f6c645f706172656e74a97265665f6669656c64a26964a96f6e5f64656c657465a76361736361646583a47061746891a4636f6465a474797065a6737472696e67a6756e69717565c384a47061746891a57374617465a474797065a6737472696e67a66f6e655f6f6692a46f70656ea6636c6f736564a764656661756c74a46f70656e83a47061746891a56578747261a474797065a36d6170a66f6e655f6f669182a16201a16191c3";

const OLD_DEFAULTS_FIELDS: [&str; 3] = ["title", "blob", "tags"];
const OLD_CONSTRAINTS_FIELDS: [&str; 7] = ["parent_id", "code", "state", "extra", "id", "a", "b"];

fn from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("fixture hex digit"))
        .collect()
}

fn old_checksum(hex: &str) -> [u8; 32] {
    from_hex(hex).try_into().expect("a 32-byte checksum")
}

/// The unchanged migration file behind [`OLD_DEFAULTS_BODY`]; `title` varies it.
fn old_defaults_file(resolver: &dyn FieldResolver, title: &str) -> SchemaMigrationBody {
    let rules = [
        ddl::field(["title"])
            .string()
            .default(title)
            .build(resolver)
            .unwrap(),
        ddl::field(["blob"])
            .bin()
            .default(FilterValue::Binary(vec![1, 2, 3]))
            .build(resolver)
            .unwrap(),
    ];
    let tags = ddl::field(["tags"])
        .list()
        .default(vec!["new", "draft"])
        .build(resolver)
        .unwrap();
    SchemaMigration::new("old-001", 1, "old defaults")
        .op(ddl::create_table("old_items").schema(rules).build())
        .unwrap()
        .op(ddl::add_schema_rule("old_items")
            .rule(tags)
            .build(resolver)
            .unwrap())
        .unwrap()
        .build()
        .unwrap()
}

/// The unchanged migration file behind [`OLD_CONSTRAINTS_BODY`].
fn old_constraints_file(resolver: &dyn FieldResolver, parent: &str) -> SchemaMigrationBody {
    let mut nested = shamir_types::types::common::TMap::default();
    nested.insert(resolver.field("b").unwrap(), DVal::Int(1));
    nested.insert(
        resolver.field("a").unwrap(),
        DVal::Array(vec![DVal::Bool(true)]),
    );
    let rules = [
        ddl::field(["parent_id"])
            .int()
            .foreign_key_on_delete(parent, "id", shamir_query_types::admin::FkAction::Cascade)
            .build(resolver)
            .unwrap(),
        ddl::field(["code"])
            .string()
            .unique()
            .build(resolver)
            .unwrap(),
        ddl::field(["state"])
            .string()
            .one_of([DVal::String("open".into()), DVal::String("closed".into())])
            .default("open")
            .build(resolver)
            .unwrap(),
        ddl::field(["extra"])
            .map()
            .one_of([DVal::Map(nested)])
            .build(resolver)
            .unwrap(),
    ];
    SchemaMigration::new("old-001", 1, "old defaults")
        .op(ddl::create_table("old_child").schema(rules).build())
        .unwrap()
        .build()
        .unwrap()
}

/// Journal `file` as a server before field ids did: the old checksum on every
/// event and the named body in the started row. `applied` runs it to the
/// released fence; otherwise the run is interrupted before any operation.
async fn journal_before_field_ids(
    db: &ShamirDb,
    target: DatabaseIdentity,
    file: &SchemaMigrationBody,
    stored_body: &str,
    checksum: [u8; 32],
    applied: bool,
) {
    let store = db.system_store();
    let context = SchemaMigrationContext::new(Actor::System, FormatEpoch::Unknown);
    let metadata = file.metadata.clone();
    let generation = store
        .acquire_schema_migration_fence(
            target,
            0,
            metadata.clone(),
            file.clone(),
            checksum,
            false,
            &context,
        )
        .await
        .unwrap();
    if applied {
        let mut steps = Vec::new();
        for index in 0..file.operations.len() as u32 {
            steps.push((JournalEventKind::OperationIntent, Some(index), None));
            steps.push((
                JournalEventKind::OperationComplete,
                Some(index),
                Some("done"),
            ));
        }
        steps.push((JournalEventKind::Applied, None, Some("verified")));
        for (kind, operation_index, evidence) in steps {
            let step = SchemaMigrationStep {
                kind,
                operation_index,
                evidence: evidence.map(str::to_owned),
            };
            store
                .append_schema_migration_event(
                    target,
                    generation,
                    metadata.clone(),
                    checksum,
                    step,
                    &context,
                )
                .await
                .unwrap();
        }
        store
            .release_schema_migration_fence(target, generation, metadata, checksum, &context)
            .await
            .unwrap();
    }
    let started = store
        .read_schema_migration_history(target)
        .await
        .unwrap()
        .events
        .remove(0);
    let body: NamedJournalBody = rmp_serde::from_slice(&from_hex(stored_body)).unwrap();
    let named = JournalEvent::<NamedJournalBody> {
        version: started.version,
        event_id: started.event_id,
        database_identity: started.database_identity,
        sequence: started.sequence,
        migration: started.migration,
        checksum: started.checksum,
        kind: started.kind,
        body: Some(body),
        timestamp_unix_micros: started.timestamp_unix_micros,
        actor: started.actor,
        server_version: started.server_version,
        format_epoch: started.format_epoch,
        operation_index: started.operation_index,
        operation_identity: started.operation_identity,
        evidence: started.evidence,
        fence_generation: started.fence_generation,
        named_fields: None,
    };
    let mut patch = shamir_types::types::common::new_map();
    patch.insert(
        "event".to_string(),
        QueryValue::Bin(rmp_serde::to_vec_named(&named).unwrap()),
    );
    wal_patch_journal_row(db, &format!("event/{target}/1"), QueryValue::Map(patch)).await;
}

/// Status and plan over an applied old migration: the unchanged file is the
/// journaled one, a changed file is not.
async fn assert_old_history_accepted(
    db: &ShamirDb,
    target: DatabaseIdentity,
    file: &SchemaMigrationBody,
    changed: (&SchemaMigrationBody, [u8; 32]),
    checksum: [u8; 32],
) {
    let status = run_status(db, "testdb", &target).await.unwrap();
    assert_eq!(str_field(&status, "checksum_validation"), "valid");
    assert_eq!(
        status.get("last_applied_checksum"),
        Some(&checksum_value(checksum))
    );
    let next = body("next", 2);
    let head = predecessor(Some("old-001"), 1, checksum);
    let planned = run_plan(
        db,
        "testdb",
        head.clone(),
        vec![
            SchemaMigrationSubmission::new(file, checksum),
            submission(&next),
        ],
        &target,
    )
    .await
    .expect("the unchanged applied file is accepted");
    assert_eq!(str_field(&planned["migration"], "id"), "next");
    let error = run_plan(
        db,
        "testdb",
        head,
        vec![
            SchemaMigrationSubmission::new(changed.0, changed.1),
            submission(&next),
        ],
        &target,
    )
    .await
    .expect_err("a really different body is refused");
    assert_code(error, "schema_migration_checksum_mismatch");
}

#[tokio::test]
async fn an_applied_migration_with_old_default_checksum_stays_applied() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &OLD_DEFAULTS_FIELDS).await;
    let resolver = scope.resolver.as_ref();
    let file = old_defaults_file(resolver, "untitled");
    let old = old_checksum(OLD_DEFAULTS_CHECKSUM);
    journal_before_field_ids(&db, target, &file, OLD_DEFAULTS_BODY, old, true).await;

    let current = |body: &SchemaMigrationBody| {
        let pins = dictionaries_with_fields(body, "main", resolver, &OLD_DEFAULTS_FIELDS);
        checksum_with(body, &pins)
    };
    assert_ne!(current(&file), old, "the literal tags of the form changed");
    let changed = old_defaults_file(resolver, "other");
    assert_old_history_accepted(
        &db,
        target,
        &file,
        (&changed, current(&changed)),
        current(&file),
    )
    .await;

    let next = body("next", 2);
    let applied = run_apply(
        &db,
        apply_request(
            &target,
            predecessor(Some("old-001"), 1, current(&file)),
            2,
            submission(&next),
        ),
    )
    .await
    .expect("the database migrates further");
    assert_eq!(str_field(&applied, "status"), "applied");
}

#[tokio::test]
async fn an_applied_migration_with_constraints_without_a_current_form_stays_applied() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &OLD_CONSTRAINTS_FIELDS).await;
    let resolver = scope.resolver.as_ref();
    let file = old_constraints_file(resolver, "old_parent");
    let old = old_checksum(OLD_CONSTRAINTS_CHECKSUM);
    journal_before_field_ids(&db, target, &file, OLD_CONSTRAINTS_BODY, old, true).await;

    let changed = old_constraints_file(resolver, "other_parent");
    let pins = dictionaries_with_fields(&changed, "main", resolver, &OLD_CONSTRAINTS_FIELDS);
    let changed_checksum =
        shamir_query_types::admin::types::schema_migration::journaled_body_checksum_with(
            &changed, &pins,
        )
        .unwrap();
    assert_old_history_accepted(&db, target, &file, (&changed, changed_checksum), old).await;

    // The same rules in a new migration are still refused, before the journal.
    let mut anew = file.clone();
    anew.metadata.id = "anew".to_owned();
    anew.metadata.ordinal = 2;
    let rows = journal_rows(&db).await;
    let error = run_apply(
        &db,
        apply_request(
            &target,
            predecessor(Some("old-001"), 1, old),
            2,
            SchemaMigrationSubmission::new(&anew, old),
        ),
    )
    .await
    .expect_err("constraints without a current form are not applied anew");
    assert!(error.to_string().contains("not admitted"), "{error}");
    assert_eq!(journal_rows(&db).await, rows);
}

#[tokio::test]
async fn an_interrupted_migration_with_old_default_checksum_resumes() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &OLD_DEFAULTS_FIELDS).await;
    let resolver = scope.resolver.as_ref();
    let file = old_defaults_file(resolver, "untitled");
    let old = old_checksum(OLD_DEFAULTS_CHECKSUM);
    journal_before_field_ids(&db, target, &file, OLD_DEFAULTS_BODY, old, false).await;

    let pins = dictionaries_with_fields(&file, "main", resolver, &OLD_DEFAULTS_FIELDS);
    let current = checksum_with(&file, &pins);
    let resumed = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            1,
            SchemaMigrationSubmission::new(&file, current),
        ),
    )
    .await
    .expect("the unchanged file resumes its own interrupted run");
    assert_eq!(str_field(&resumed, "status"), "applied");
    assert!(db.get_db("testdb").unwrap().has_table("main", "old_items"));
    let status = run_status(&db, "testdb", &target).await.unwrap();
    assert_eq!(str_field(&status, "checksum_validation"), "valid");
    assert_eq!(
        status.get("last_applied_checksum"),
        Some(&checksum_value(current))
    );
}

// ── a map in `one_of` ────────────────────────────────────────────────────────

const MAPPED_FIELDS: [&str; 2] = ["extra", "a"];

fn mapped_rules(resolver: &dyn FieldResolver, member: DVal) -> [FieldRuleDto; 1] {
    [ddl::field(["extra"])
        .map()
        .one_of([member])
        .build(resolver)
        .unwrap()]
}

fn map_member(resolver: &dyn FieldResolver) -> DVal {
    let mut map = shamir_types::types::common::TMap::default();
    map.insert(resolver.field("a").unwrap(), DVal::Int(1));
    DVal::Map(map)
}

/// Journal an interrupted run of a migration that creates `mapped` with a map
/// in `one_of`, resume it, and check the stored rules. `stored_as` creates the
/// table first, as a server that lost the member left it.
async fn resume_mapped_migration(stored_as: Option<DVal>) {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &MAPPED_FIELDS).await;
    let resolver = scope.resolver.as_ref();
    let rules = mapped_rules(resolver, map_member(resolver));
    let file = SchemaMigration::new("old-001", 1, "map members")
        .op(ddl::create_table("mapped").schema(rules.clone()).build())
        .unwrap()
        .build()
        .unwrap();
    let pins = dictionaries_with_fields(&file, "main", resolver, &MAPPED_FIELDS);
    let checksum =
        shamir_query_types::admin::types::schema_migration::journaled_body_checksum_with(
            &file, &pins,
        )
        .unwrap();

    let interrupted = stored_as.is_some();
    if let Some(member) = stored_as {
        let mut b = Batch::new();
        b.scopes([scope.scope.clone()]);
        b.create_table(
            "ct",
            ddl::create_table("mapped").schema(mapped_rules(resolver, member)),
        );
        db.execute_as(OWNER, "testdb", &b.try_build().unwrap())
            .await
            .unwrap();
    }
    let store = db.system_store();
    let context = SchemaMigrationContext::new(Actor::System, FormatEpoch::Unknown);
    let generation = store
        .acquire_schema_migration_fence(
            target,
            0,
            file.metadata.clone(),
            file.clone(),
            checksum,
            false,
            &context,
        )
        .await
        .unwrap();
    if interrupted {
        let step = SchemaMigrationStep {
            kind: JournalEventKind::OperationIntent,
            operation_index: Some(0),
            evidence: Some("pre_state=absent".to_owned()),
        };
        store
            .append_schema_migration_event(
                target,
                generation,
                file.metadata.clone(),
                checksum,
                step,
                &context,
            )
            .await
            .unwrap();
    }

    let resumed = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            generation,
            SchemaMigrationSubmission::new(&file, checksum),
        ),
    )
    .await
    .expect("the journaled migration resumes");
    assert_eq!(str_field(&resumed, "status"), "applied");

    let mut b = Batch::new();
    b.get_table_schema("gs", ddl::get_table_schema("mapped"));
    let response = db
        .execute_as(OWNER, "testdb", &b.try_build().unwrap())
        .await
        .unwrap();
    let QueryRecord::TypedReply(reply) = &response.results[&OpSlot(0)].records[0] else {
        panic!("expected a typed reply");
    };
    let TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(receipt)) = &**reply else {
        panic!("expected a schema");
    };
    assert_eq!(
        receipt.schema[0].constraints.one_of,
        rules[0].constraints.one_of
    );
}

#[tokio::test]
async fn a_journaled_migration_with_a_map_member_resumes() {
    resume_mapped_migration(None).await;
}

#[tokio::test]
async fn a_table_left_with_null_for_a_map_member_is_finished_on_resume() {
    resume_mapped_migration(Some(DVal::Null)).await;
}

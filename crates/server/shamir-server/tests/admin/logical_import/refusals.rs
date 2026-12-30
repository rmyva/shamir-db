//! Typed incoherence/conflict refusals that pass verification but fail the
//! preflight, target and lock contract checks — each proves the typed
//! variant and that nothing is published and no lock or stage is left.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use shamir_db::access::Actor;
use shamir_db::engine::validator::WriteOp;
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_db::SystemStoreConfig;
use shamir_server::logical_import::{self, LogicalImportError};
use shamir_sync::replication_seed::{
    AclItem, DatabaseItem, LogicalValue, ResourceRef, SettingItem, SettingKey,
};
use shamir_types::types::record_id::RecordId;
use tokio_util::sync::CancellationToken;

use crate::logical_import::common::assert_no_leftovers;
use crate::logical_import::common::assert_target_untouched;
use crate::logical_import::common::build_fixture;
use crate::logical_import::common::change_record_key;
use crate::logical_import::common::export_args;
use crate::logical_import::common::export_now;
use crate::logical_import::common::handcrafted_bytes;
use crate::logical_import::common::handcrafted_bytes_for_database;
use crate::logical_import::common::handcrafted_bytes_with;
use crate::logical_import::common::handcrafted_bytes_with_schema;
use crate::logical_import::common::handcrafted_records_bytes;
use crate::logical_import::common::import_args;
use crate::logical_import::common::import_args_as_db;
use crate::logical_import::common::import_now;
use crate::logical_import::common::runtime;
use crate::logical_import::common::write_bytes;

/// Table schema state that cannot be restored is refused before staging.
#[test]
fn table_schema_state_is_refused_before_stage_creation() {
    let cases = [(1, None), (0, Some("validator".to_owned()))];
    for (schema_version, schema_validator) in cases {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let artifact = write_bytes(
            &root.join("schema-state.mpack"),
            &handcrafted_bytes_with_schema(
                DatabaseItem {
                    name: "app".into(),
                    owner: None,
                    group: None,
                    mode: 0o644,
                    settings: Vec::new(),
                },
                None,
                schema_version,
                schema_validator,
                None,
            ),
        );
        let target = root.join("target");
        let error =
            import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
        assert!(matches!(error, LogicalImportError::Preflight(_)));
        assert_no_leftovers(&root, &target);
    }
}

/// Every ACL must resolve to one exported database, repository, table or
/// supported setting; unresolved resources and owner/mode mismatches are
/// refused before a target stage is created.
#[test]
fn acl_resources_must_resolve_and_match_definition_meta_before_stage() {
    let cases = [
        AclItem {
            resource: ResourceRef {
                database: "app".into(),
                repository: Some("main".into()),
                table: Some("missing".into()),
                object: None,
            },
            owner: None,
            group: None,
            mode: 0o600,
            grants: Vec::new(),
        },
        AclItem {
            resource: ResourceRef {
                database: "app".into(),
                repository: Some("main".into()),
                table: Some("rows".into()),
                object: None,
            },
            owner: None,
            group: None,
            mode: 0o640,
            grants: Vec::new(),
        },
        AclItem {
            resource: ResourceRef {
                database: "app".into(),
                repository: Some("main".into()),
                table: Some("rows".into()),
                object: None,
            },
            owner: Some("alice".into()),
            group: None,
            mode: 0o600,
            grants: Vec::new(),
        },
        AclItem {
            resource: ResourceRef {
                database: "app".into(),
                repository: None,
                table: None,
                object: Some("missing_setting".into()),
            },
            owner: None,
            group: None,
            mode: 0o600,
            grants: Vec::new(),
        },
    ];
    for (index, acl) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let database = DatabaseItem {
            name: "app".into(),
            owner: None,
            group: None,
            mode: 0o644,
            settings: Vec::new(),
        };
        let artifact = write_bytes(
            &root.join(format!("invalid-acl-{index}.mpack")),
            &handcrafted_bytes_with_schema(database, None, 0, None, Some(acl)),
        );
        let target = root.join("target");
        let error = import_now(&import_args(&artifact, &target), CancellationToken::new())
            .expect_err("unresolved or inconsistent ACL must be refused");
        assert!(matches!(error, LogicalImportError::Preflight(_)));
        assert_no_leftovers(&root, &target);
    }
}

/// A table ACL with matching metadata is accepted by preflight and published.
#[test]
fn matching_optional_acl_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let database = DatabaseItem {
        name: "app".into(),
        owner: None,
        group: None,
        mode: 0o644,
        settings: Vec::new(),
    };
    let acl = AclItem {
        resource: ResourceRef {
            database: "app".into(),
            repository: Some("main".into()),
            table: Some("rows".into()),
            object: None,
        },
        owner: None,
        group: None,
        mode: 0o600,
        grants: Vec::new(),
    };
    let artifact = write_bytes(
        &root.join("matching-acl.mpack"),
        &handcrafted_bytes_with_schema(database, None, 0, None, Some(acl)),
    );
    let target = root.join("target");
    let report = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();
    assert!(report.published);
}

#[test]
fn reserved_artifact_database_is_refused_before_stage_and_keeps_typed_error() {
    // Removing the preflight-name guard makes this artifact import proceed into the stage.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("reserved.mpack"),
        &handcrafted_bytes_for_database("users", None, None),
    );
    let target = root.join("target");
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(
        error,
        LogicalImportError::Engine(shamir_db::DbError::Validation(_))
    ));
    assert!(error.to_string().contains("reserved"));
    assert!(error.to_string().contains("users"));
    assert_no_leftovers(&root, &target);
}

#[test]
fn reserved_as_db_is_refused_before_lock_creation() {
    // The planted conflicting lock proves the guard fires before the lock acquisition: with the broken order the run fails with LogicalImportError::Lock instead of the typed refusal, and the guard must not consume the pre-existing lock file.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("app.mpack"),
        &handcrafted_bytes_for_database("app", None, None),
    );
    let target = root.join("target");
    let lock = root.join("target.import.lock");
    std::fs::write(&lock, b"held").unwrap();
    let error = import_now(
        &import_args_as_db(&artifact, &target, "users"),
        CancellationToken::new(),
    )
    .unwrap_err();
    assert!(!matches!(&error, LogicalImportError::Lock(_)));
    assert!(matches!(
        &error,
        LogicalImportError::Engine(shamir_db::DbError::Validation(_))
    ));
    assert!(error
        .to_string()
        .contains("database name 'users' is reserved by the server"));
    assert_eq!(std::fs::read(&lock).unwrap(), b"held".to_vec());
}

#[test]
fn reserved_retry_name_does_not_mutate_existing_target() {
    // A reserved source name must be refused in the existing-target retry branch before its receipt is read.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("users.mpack"),
        &handcrafted_bytes_for_database("users", None, None),
    );
    let app_artifact = write_bytes(
        &root.join("app.mpack"),
        &handcrafted_bytes_for_database("app", None, None),
    );
    let target = root.join("target");
    import_now(
        &import_args(&app_artifact, &target),
        CancellationToken::new(),
    )
    .unwrap();
    std::fs::remove_file(target.join(".logical-import-receipt.json")).unwrap();
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(
        &error,
        LogicalImportError::Engine(shamir_db::DbError::Validation(_))
    ));
    assert!(error
        .to_string()
        .contains("database name 'users' is reserved by the server"));
    assert!(target.join("shamir_db_meta.redb").exists());
    assert_target_untouched(&root, &target);
}

#[test]
fn reserved_source_name_with_safe_override_imports() {
    // Checking the source name despite a safe --as-db rejects a valid routed import.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("users.mpack"),
        &handcrafted_bytes_for_database("users", None, None),
    );
    let target = root.join("target");
    let report = import_now(
        &import_args_as_db(&artifact, &target, "app2"),
        CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(report.database, "app2");
    assert!(target.is_dir());
    let catalogue = runtime().block_on(async {
        shamir_db::ShamirDb::init(shamir_db::SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        ))
        .await
        .unwrap()
    });
    assert!(runtime()
        .block_on(catalogue.system_store().load_database("app2"))
        .unwrap()
        .is_some());
    assert!(runtime()
        .block_on(catalogue.system_store().load_database("users"))
        .unwrap()
        .is_none());
}

#[test]
fn empty_existing_target_is_preserved_until_publish() {
    // Removing an empty target in prepare_target_name loses it on refusal and can discard its permissions.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let valid = write_bytes(
        &root.join("app.mpack"),
        &handcrafted_bytes_for_database("app", None, None),
    );
    let target = root.join("target");
    std::fs::create_dir(&target).unwrap();
    // A data directory holds keys and verifiers: the published one is its
    // owner's alone, whatever mode the empty target had.
    #[cfg(unix)]
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
    #[cfg(not(unix))]
    let before = std::fs::metadata(&target).unwrap().permissions();
    import_now(&import_args(&valid, &target), CancellationToken::new()).unwrap();
    assert!(target.join(".logical-import-receipt.json").exists());
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o700
    );
    #[cfg(not(unix))]
    assert_eq!(std::fs::metadata(&target).unwrap().permissions(), before);

    let empty_target = root.join("empty-target");
    std::fs::create_dir(&empty_target).unwrap();
    let before_empty = std::fs::metadata(&empty_target).unwrap().permissions();
    let reserved = write_bytes(
        &root.join("users.mpack"),
        &handcrafted_bytes_for_database("users", None, None),
    );
    let error = import_now(
        &import_args(&reserved, &empty_target),
        CancellationToken::new(),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        LogicalImportError::Engine(shamir_db::DbError::Validation(_))
    ));
    assert!(empty_target.is_dir());
    assert_eq!(
        std::fs::metadata(&empty_target).unwrap().permissions(),
        before_empty
    );
}

/// An artifact whose database owner names an identity that is not exported
/// fails the preflight coherence check; the target stays absent with no
/// lock or stage left behind.
#[test]
fn unresolved_owner_is_refused_with_nothing_published() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("ghost.mpack"),
        &handcrafted_bytes(Some("ghost"), None),
    );
    let target = root.join("target");
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(error, LogicalImportError::Preflight(_)));
    assert!(error.to_string().contains("not an exported identity"));
    assert_no_leftovers(&root, &target);
}

/// A durability override persisted after publication invalidates retry with
/// the repository-specific mismatch reason.
#[test]
fn retry_rejects_added_repository_durability_override() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_fixture(&root));
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .unwrap();
    let mut repository = rt
        .block_on(home.system_store().load_repository_record("app", "main"))
        .unwrap()
        .expect("imported repository row");
    let mut durability = new_map();
    durability.insert("wal_commit".to_owned(), QueryValue::Str("synced".into()));
    let QueryValue::Map(fields) = &mut repository else {
        panic!("repository catalogue row is a map");
    };
    fields.insert("durability".to_owned(), QueryValue::Map(durability));
    rt.block_on(home.system_store().save_repository_meta(&repository))
        .unwrap();
    drop(home);
    drop(rt);

    let error = import_now(&import_args(&artifact, &target), CancellationToken::new())
        .expect_err("durability override must invalidate retry");
    assert!(matches!(&error, LogicalImportError::Receipt(_)));
    assert!(error
        .to_string()
        .contains("repository 'main' durability does not match the artifact"));
}

/// A newly persisted empty schema is refused at the table schema-state check.
#[test]
fn retry_rejects_added_schema() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_fixture(&root));
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .unwrap();
    let mut table = rt
        .block_on(home.system_store().load_table_record("app", "main", "rows"))
        .unwrap()
        .expect("imported table row");
    let QueryValue::Map(fields) = &mut table else {
        panic!("table catalogue row is a map");
    };
    fields.insert("schema".to_owned(), QueryValue::List(Vec::new()));
    fields.insert("schema_version".to_owned(), QueryValue::Int(1));
    fields.insert(
        "schema_validator_id".to_owned(),
        QueryValue::Str(RecordId::new().to_string()),
    );
    rt.block_on(home.system_store().save_table_meta(&table))
        .unwrap();
    drop(home);
    drop(rt);

    let error = import_now(&import_args(&artifact, &target), CancellationToken::new())
        .expect_err("schema must invalidate retry");
    assert!(matches!(&error, LogicalImportError::Receipt(_)));
    assert!(error
        .to_string()
        .contains("table 'main/rows' schema state does not match the artifact"));
}

/// A persisted declarative transform survives reopening; schema state is the
/// first retry refusal because validation checks it before table bindings.
#[test]
fn retry_rejects_persisted_transform_schema() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_fixture(&root));
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .unwrap();
    let repo = home.get_db("app").unwrap().get_repo("main").unwrap();
    let field_id = rt.block_on(async {
        repo.repo_interner()
            .await
            .unwrap()
            .get()
            .await
            .unwrap()
            .get_ind("i")
            .expect("fixture field i")
            .id()
    });
    let mut rule = new_map();
    rule.insert(
        "path".to_owned(),
        QueryValue::List(vec![QueryValue::Int(i64::try_from(field_id).unwrap())]),
    );
    rule.insert("type".to_owned(), QueryValue::Str("int".into()));
    rule.insert("auto_now_add".to_owned(), QueryValue::Bool(true));
    let mut table = rt
        .block_on(home.system_store().load_table_record("app", "main", "rows"))
        .unwrap()
        .expect("imported table row");
    let QueryValue::Map(fields) = &mut table else {
        panic!("table catalogue row is a map");
    };
    fields.insert(
        "schema".to_owned(),
        QueryValue::List(vec![QueryValue::Map(rule)]),
    );
    fields.insert("schema_version".to_owned(), QueryValue::Int(1));
    fields.insert(
        "schema_validator_id".to_owned(),
        QueryValue::Str(RecordId::new().to_string()),
    );
    rt.block_on(home.system_store().save_table_meta(&table))
        .unwrap();
    drop(repo);
    drop(home);
    drop(rt);

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .unwrap();
    let table = rt.block_on(home.get_table("app", "main", "rows")).unwrap();
    assert_eq!(table.schema_transforms().len(), 1);
    drop(table);
    drop(home);
    drop(rt);

    let error = import_now(&import_args(&artifact, &target), CancellationToken::new())
        .expect_err("persisted transform schema must invalidate retry");
    assert!(matches!(&error, LogicalImportError::Receipt(_)));
    assert!(error
        .to_string()
        .contains("table 'main/rows' schema state does not match the artifact"));
}

/// A persisted validator binding added after publication is refused with its
/// specific unsupported-binding reason.
#[test]
fn retry_rejects_added_validator_binding() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_fixture(&root));
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .unwrap();
    rt.block_on(async {
        home.register_native_validator("retry_validator", false, |_, _, _| {
            shamir_db::engine::validator::Validation::accept()
        })
        .await
        .unwrap();
        home.bind_validator(
            "app",
            "main",
            "rows",
            "retry_validator",
            vec![WriteOp::Insert],
            1000,
        )
        .await
        .unwrap();
    });
    drop(home);
    drop(rt);

    let error = import_now(&import_args(&artifact, &target), CancellationToken::new())
        .expect_err("validator binding must invalidate retry");
    assert!(matches!(&error, LogicalImportError::Receipt(_)));
    assert!(error.to_string().contains(
        "table 'main/rows' logical-export validator/FK/transform bindings are not implemented"
    ));
}

/// Adding an index after publication makes repeat-import validation refuse the
/// target, and the failed retry releases all opened target stores.
#[test]
fn retry_rejects_extra_index_and_releases_target_for_immediate_retry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_fixture(&root));
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .unwrap();
    rt.block_on(async {
        home.get_db("app")
            .unwrap()
            .create_index("main", "rows", "extra_idx", &["s"])
            .await
            .unwrap();
    });
    drop(home);
    drop(rt);

    for _ in 0..2 {
        let error = import_now(&import_args(&artifact, &target), CancellationToken::new())
            .expect_err("extra index must invalidate retry");
        assert!(matches!(&error, LogicalImportError::Receipt(_)));
        assert!(error
            .to_string()
            .contains("table 'main/rows' logical-export index descriptors are not implemented"));
        let rt = runtime();
        let home = rt
            .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
                target.join("shamir_db_meta.redb"),
            )))
            .expect("retry must release target stores");
        drop(home);
        drop(rt);
    }
}

/// A record changed after publication makes repeat-import validation refuse
/// with the content mismatch, and the failed retry releases opened stores.
#[test]
fn retry_rejects_changed_record_content_and_releases_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("dump.mpack"),
        &handcrafted_bytes(None, Some(vec![1; 16])),
    );
    let target = root.join("target");
    import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .unwrap();
    let db = home.get_db("app").unwrap();
    let table = rt.block_on(db.get_table("main", "rows")).unwrap();
    let key = RecordId([1; 16]);
    assert!(rt.block_on(table.delete(key)).unwrap());
    // A direct delete is not in the write-ahead log.
    rt.block_on(home.flush_all_waiting()).unwrap();
    drop(table);
    drop(db);
    drop(home);
    drop(rt);

    let rt = runtime();
    for _ in 0..2 {
        let error = rt
            .block_on(logical_import::import(
                import_args(&artifact, &target),
                CancellationToken::new(),
            ))
            .expect_err("changed record content must invalidate retry");
        assert!(matches!(error, LogicalImportError::Receipt(_)));
        assert!(error
            .to_string()
            .contains("records of 'main/rows' differ from the artifact"));
    }
    drop(rt);

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .expect("failed retry must release target stores");
    drop(home);
    drop(rt);
}

/// Rows for other databases must not invalidate a retry scoped to this import.
#[test]
fn retry_ignores_database_rows_outside_imported_database() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("app.mpack"),
        &handcrafted_bytes_for_database("app", None, None),
    );
    let target = root.join("target");
    import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();

    let rt = runtime();
    let home = rt
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            target.join("shamir_db_meta.redb"),
        )))
        .unwrap();
    rt.block_on(home.create_db_as("extra", Actor::System))
        .unwrap();
    drop(home);
    drop(rt);

    assert!(
        !import_now(&import_args(&artifact, &target), CancellationToken::new())
            .unwrap()
            .published
    );
}

/// A record whose raw key is not the 16-byte record id is a typed preflight
/// refusal even though the frame verifies; nothing is published.
#[test]
fn raw_key_that_is_not_16_bytes_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("short.mpack"),
        &handcrafted_bytes(None, Some(vec![1, 2, 3])),
    );
    let target = root.join("target");
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(error, LogicalImportError::Preflight(_)));
    assert!(error.to_string().contains("16-byte record id"));
    assert_no_leftovers(&root, &target);
}

/// Test the actual import entry with artifacts differing in exactly one record
/// key. The duplicate is the writer's container with the second key rewritten
/// (the verifier refuses it at the second record, before the trailer); the
/// control is built by the writer with a distinct second key and imports.
#[test]
fn duplicate_key_is_typed_refusal_before_publication_and_key_change_imports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let base = handcrafted_records_bytes(&[
        ("main", "rows", vec![0x01; 16]),
        ("main", "rows", vec![0x02; 16]),
    ])
    .unwrap();
    let duplicate = change_record_key(&base, 1, &[0x02; 16], vec![0x01; 16]);
    // Built by the format writer, not by surgery: the trailer digests of a
    // rewritten container are not recomputed, so only the writer yields a
    // control that passes to publication.
    let control = handcrafted_records_bytes(&[
        ("main", "rows", vec![0x01; 16]),
        ("main", "rows", vec![0x03; 16]),
    ])
    .unwrap();
    let duplicate_path = write_bytes(&root.join("duplicate.mpack"), &duplicate);
    let control_path = write_bytes(&root.join("control.mpack"), &control);
    let target = root.join("duplicate-target");

    // Old code: DumpReader rejects this in the verifier's generic SeedError
    // path; preflight reports only Artifact. It does not provide the required
    // DuplicateRecordKey variant, table name or bounded key preview.
    let duplicate_error = import_now(
        &import_args(&duplicate_path, &target),
        CancellationToken::new(),
    )
    .unwrap_err();
    assert!(matches!(
        duplicate_error,
        LogicalImportError::DuplicateRecordKey { .. }
    ));
    let _message = duplicate_error.to_string();
    assert_no_leftovers(&root, &target);

    // The valid control differs from the duplicate artifact only at key[1].
    let control_target = root.join("control-target");
    let report = import_now(
        &import_args(&control_path, &control_target),
        CancellationToken::new(),
    )
    .unwrap();
    assert!(report.published);
    assert!(control_target.join("shamir_db_meta.redb").exists());
}

/// The typed refusal also holds when the target already exists (preflight
/// runs before the receipt is read): the directory keeps its exact bytes.
#[test]
fn duplicate_key_into_an_existing_target_leaves_its_bytes_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let base = handcrafted_records_bytes(&[
        ("main", "rows", vec![0x01; 16]),
        ("main", "rows", vec![0x02; 16]),
    ])
    .unwrap();
    let duplicate = change_record_key(&base, 1, &[0x02; 16], vec![0x01; 16]);
    let artifact = write_bytes(&root.join("duplicate.mpack"), &duplicate);
    let target = root.join("existing-target");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"precious").unwrap();
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(
        error,
        LogicalImportError::DuplicateRecordKey { .. }
    ));
    assert_eq!(
        std::fs::read(target.join("keep.txt")).unwrap(),
        b"precious".to_vec(),
        "existing target bytes unchanged"
    );
    assert_eq!(
        std::fs::read_dir(&target).unwrap().count(),
        1,
        "nothing added to the existing target"
    );
    assert_target_untouched(&root, &target);
}

/// Equal raw keys are scoped to a table: the same key in another table is
/// accepted. Old preflight checks only key length/table existence and accepts
/// this; a faulty global key tracker would reject it.
#[test]
fn same_key_in_different_tables_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = write_bytes(
        &root.join("cross-table.mpack"),
        &handcrafted_records_bytes(&[
            ("main", "other", vec![0x07; 16]),
            ("main", "rows", vec![0x07; 16]),
        ])
        .unwrap(),
    );
    let target = root.join("target");
    let report = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();
    assert!(report.published);
    assert!(target.join("shamir_db_meta.redb").exists());
}

/// The format's record order is strict as well as unique. This catches a
/// preflight that notices equality but overlooks descending keys. Old code
/// reports only Artifact from DumpReader; it lacks typed table/key context.
#[test]
fn out_of_order_key_is_typed_refusal_without_publication() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let base = handcrafted_records_bytes(&[
        ("main", "rows", vec![0x01; 16]),
        ("main", "rows", vec![0x02; 16]),
    ])
    .unwrap();
    let bytes = change_record_key(&base, 1, &[0x02; 16], vec![0x00; 16]);
    let artifact = write_bytes(&root.join("out-of-order.mpack"), &bytes);
    let target = root.join("target");
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(
        error,
        LogicalImportError::OutOfOrderRecordKey { .. }
    ));
    let _message = error.to_string();
    assert_no_leftovers(&root, &target);
}

/// An existing non-empty target directory is refused: no receipt, no publish,
/// target contents untouched, no lock or stage left behind. The landed driver
/// inspects the target only through the idempotent-retry path, so this surfaces
/// as the receipt refusal for a directory that was never imported.
#[test]
fn non_empty_target_is_refused_without_touching_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_fixture(&root));
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"precious").unwrap();
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(error, LogicalImportError::Receipt(_)));
    assert_eq!(
        std::fs::read(target.join("keep.txt")).unwrap(),
        b"precious".to_vec(),
        "target contents untouched"
    );
    assert_target_untouched(&root, &target);
}

/// An existing `<target>.import.lock` refuses the import before the target
/// is even inspected; the pre-existing lock file is left exactly as found.
#[test]
fn existing_import_lock_refuses_the_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_fixture(&root));
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    let lock = root.join("target.import.lock");
    std::fs::write(&lock, b"held").unwrap();
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(error, LogicalImportError::Lock(_)));
    assert!(error.to_string().contains("import.lock"));
    assert_eq!(std::fs::read(&lock).unwrap(), b"held".to_vec());
    assert!(!target.exists());
    assert!(
        !std::fs::read_dir(&root).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".logical-import-")),
        "no stage without the lock"
    );
}

/// A complete target is accepted as an idempotent retry only when the
/// receipt matches; a target without a receipt (a foreign directory) is
/// refused instead of merged or overwritten.
#[test]
fn receipt_less_target_is_never_merged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_fixture(&root));
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();
    // Remove the receipt: the next attempt must refuse, not re-verify.
    let receipt = target.join(".logical-import-receipt.json");
    if receipt.exists() {
        std::fs::remove_file(&receipt).unwrap();
    } else {
        panic!("published target should carry an import receipt");
    }
    let error = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
    assert!(matches!(error, LogicalImportError::Receipt(_)));
    assert!(error.to_string().contains("without a"));
    assert!(target.join("shamir_db_meta.redb").exists(), "target intact");
    assert_target_untouched(&root, &target);
    // The removed receipt is the test's only mutation; restore semantics by
    // confirming the directory was NOT republished over.
    assert!(!receipt.exists());
}

fn access_entry(key: SettingKey, owner: Option<&str>, mode: i64) -> SettingItem {
    let owner = owner.map_or(LogicalValue::Null, |name| LogicalValue::Str(name.into()));
    SettingItem {
        key,
        value: LogicalValue::Map(vec![
            ("owner".into(), owner),
            ("group".into(), LogicalValue::Null),
            ("mode".into(), LogicalValue::Int(mode)),
        ]),
    }
}

/// An access setting the server could not restore as written is refused
/// before anything is staged: none is dropped or altered silently.
#[test]
fn unrestorable_access_settings_are_refused_before_stage() {
    let namespace = || access_entry(SettingKey::FunctionNamespaceMeta, None, 0o700);
    let cases = [
        (
            "root owner without execute",
            None,
            vec![access_entry(SettingKey::RootMeta, Some("alice"), 0o600)],
        ),
        ("database group", Some("staff"), Vec::new()),
        ("duplicate entry", None, vec![namespace(), namespace()]),
        (
            "mode beyond 7777",
            None,
            vec![access_entry(SettingKey::CompilerMeta, None, 0o10700)],
        ),
    ];
    for (case, group, settings) in cases {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let database = DatabaseItem {
            name: "app".into(),
            owner: None,
            group: group.map(String::from),
            mode: 0o700,
            settings,
        };
        let artifact = write_bytes(
            &root.join("refused.mpack"),
            &handcrafted_bytes_with(database, None),
        );
        let target = root.join("target");
        let error =
            import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap_err();
        assert!(
            matches!(error, LogicalImportError::Preflight(_)),
            "{case}: {error}"
        );
        assert_no_leftovers(&root, &target);
    }
}

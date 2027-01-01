use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::user_record::UserRecord;
use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_server_security::user_directory::FjallUserDirectory;
use shamir_sync::replication_seed::{encode_canonical, IdentityKind, PortableItem};
use shamir_types::types::value::QueryValue;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::super::export;
use super::super::progress::CheckedIo;
use super::super::projection::{
    resource, unsupported_definition_owner, Projection, REFUSED_DEFINITION_FAMILIES,
};
use super::super::LogicalExportArgs;
use crate::logical_import::{
    import, import_with_late_replace, LogicalImportArgs, LogicalImportError,
};

/// Plain string-keyed system-setting map (projection input is not
/// field-intered).
fn setting_map(owner: i64, mode: i64) -> QueryValue {
    let mut map = shamir_types::types::common::new_map();
    map.insert("owner".to_string(), QueryValue::Int(owner));
    map.insert("mode".to_string(), QueryValue::Int(mode));
    QueryValue::Map(map)
}

#[test]
fn refused_definition_families_use_real_catalogue_ownership() {
    assert_eq!(
        REFUSED_DEFINITION_FAMILIES,
        ["functions", "validators", "function_folders", "groups"]
    );
    let identities = BTreeMap::from([
        ("db-1".to_owned(), "app".to_owned()),
        ("db-2".to_owned(), "other".to_owned()),
    ]);
    let function = |owner: Option<&str>| {
        let mut row = shamir_types::types::common::new_map();
        if let Some(owner) = owner {
            row.insert("home_db".into(), QueryValue::Str(owner.into()));
        }
        QueryValue::Map(row)
    };
    assert!(
        unsupported_definition_owner("functions", &function(None), "app", &identities).unwrap()
    );
    assert!(unsupported_definition_owner(
        "functions",
        &function(Some("unknown")),
        "app",
        &identities
    )
    .unwrap());
    assert!(
        unsupported_definition_owner("functions", &function(Some("db-1")), "app", &identities)
            .unwrap()
    );
    assert!(!unsupported_definition_owner(
        "functions",
        &function(Some("db-2")),
        "app",
        &identities
    )
    .unwrap());

    let validator = |name: &str, bindings: Option<Vec<QueryValue>>| {
        let mut row = shamir_types::types::common::new_map();
        row.insert("name".into(), QueryValue::Str(name.into()));
        if let Some(bindings) = bindings {
            row.insert("bound_in".into(), QueryValue::List(bindings));
        }
        QueryValue::Map(row)
    };
    let binding = |reference: &str| QueryValue::Str(reference.into());
    assert!(unsupported_definition_owner(
        "validators",
        &validator("check", Some(vec![binding("app/main/rows")])),
        "app",
        &identities
    )
    .unwrap());
    assert!(!unsupported_definition_owner(
        "validators",
        &validator("check", Some(vec![binding("other/foreign/rows")])),
        "app",
        &identities
    )
    .unwrap());
    assert!(unsupported_definition_owner(
        "validators",
        &validator("check", None),
        "app",
        &identities
    )
    .unwrap());
    assert!(unsupported_definition_owner(
        "validators",
        &validator("check", Some(vec![binding("missing/main/rows")])),
        "app",
        &identities
    )
    .unwrap());
    assert!(unsupported_definition_owner(
        "validators",
        &validator("__schema__/app/main/rows", None),
        "app",
        &identities
    )
    .unwrap());
    assert!(!unsupported_definition_owner(
        "validators",
        &validator("__schema__/other/foreign/rows", None),
        "app",
        &identities
    )
    .unwrap());
    assert!(
        unsupported_definition_owner("function_folders", &function(None), "app", &identities)
            .unwrap()
    );
    assert!(unsupported_definition_owner("groups", &function(None), "app", &identities).unwrap());
}

fn run<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// A dump whose database belongs to the account `alice`, so that it carries
/// one identity, and the arguments of its import.
fn owned_dump(root: &Path) -> LogicalImportArgs {
    run(super::offline_tests::fixture(root, false));
    let users = FjallUserDirectory::open(root.join("users")).unwrap();
    let alice = users.insert_disabled_import("alice".into(), None).unwrap();
    drop(users);
    run(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(root.join("shamir_db_meta.redb")))
            .await
            .unwrap();
        home.set_resource_meta(
            &ResourcePath::database("app"),
            &ResourceMeta::owned_enforced(Actor::User(principal64(alice))),
        )
        .await
        .unwrap();
        home.flush_all_waiting().await.unwrap();
    });
    let artifact = root.join("app.dump");
    let export_args = LogicalExportArgs {
        db: "app".into(),
        output: artifact.clone(),
        repo: Some("main".into()),
        table: Some("rows".into()),
        schema_only: false,
        include_artifacts: false,
    };
    run(export(root, &export_args, CancellationToken::new())).unwrap();
    LogicalImportArgs {
        input: artifact,
        target: root.join("target"),
        schema_only: false,
        as_db: None,
    }
}

#[test]
fn retry_allows_account_state_change_but_refuses_new_global_validator() {
    let dir = tempfile::tempdir().unwrap();
    let args = owned_dump(dir.path());
    let target = args.target.clone();
    run(import(args.clone(), CancellationToken::new())).unwrap();
    let users = FjallUserDirectory::open(target.join("users")).unwrap();
    users.set_superuser("alice", true, 100).unwrap();
    drop(users);
    let accepted = run(import(args.clone(), CancellationToken::new())).unwrap();
    assert!(!accepted.published);

    let open_target = || async {
        ShamirDb::init(SystemStoreConfig::Fjall(target.join("shamir_db_meta.redb")))
            .await
            .unwrap()
    };
    run(async {
        let home = open_target().await;
        let mut validator = shamir_types::types::common::new_map();
        validator.insert("name".into(), QueryValue::Str("global_validator".into()));
        home.system_store()
            .save_validator(
                "global_validator",
                &QueryValue::Map(validator),
                &ResourceMeta::owned_enforced(Actor::System),
            )
            .await
            .unwrap();
        home.flush_all_waiting().await.unwrap();
    });
    let receipt = target.join(".logical-import-receipt.json");
    let before = fs::read(&receipt).unwrap();
    let error = run(import(args.clone(), CancellationToken::new())).unwrap_err();
    assert!(matches!(error, LogicalImportError::Receipt(_)), "{error}");
    assert!(error.to_string().contains("validators"), "{error}");
    assert_eq!(fs::read(&receipt).unwrap(), before);

    // Nothing else of the target was touched: without the row it is accepted.
    run(async {
        let home = open_target().await;
        home.system_store()
            .remove_validator("global_validator")
            .await
            .unwrap();
        home.flush_all_waiting().await.unwrap();
    });
    run(import(args, CancellationToken::new())).unwrap();
}

#[test]
fn retry_names_the_owner_whose_account_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let args = owned_dump(dir.path());
    run(import(args.clone(), CancellationToken::new())).unwrap();
    let db = fjall::Database::builder(args.target.join("users"))
        .open()
        .unwrap();
    let rows = db
        .keyspace("users_v1", fjall::KeyspaceCreateOptions::default)
        .unwrap();
    rows.insert("alice", "not a persisted user").unwrap();
    db.persist(fjall::PersistMode::SyncAll).unwrap();
    drop(rows);
    drop(db);
    let error = run(import(args, CancellationToken::new())).unwrap_err();
    assert!(
        matches!(&error, LogicalImportError::Receipt(m) if m.contains("cannot read identity 'alice'")),
        "{error}"
    );
}

#[test]
fn first_import_checks_the_staged_owners_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let args = owned_dump(dir.path());
    let parent = dir.path().to_owned();
    let error = run(import_with_late_replace(
        args.clone(),
        CancellationToken::new(),
        Box::new(move || {
            let stage = fs::read_dir(&parent)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.is_dir()
                        && path
                            .file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(".logical-import-")
                })
                .expect("the stage beside the target");
            let users = FjallUserDirectory::open(stage.join("users")).unwrap();
            assert!(users.remove("alice").unwrap());
        }),
    ))
    .unwrap_err();
    assert!(
        matches!(&error, LogicalImportError::Validation(m) if m.contains("lost identity 'alice'")),
        "{error}"
    );
    assert!(!args.target.exists());
}

#[test]
fn identity_projection_contains_names_not_credentials_or_admin_roles() {
    let root = tempfile::tempdir().unwrap();
    let directory = FjallUserDirectory::open(root.path().join("users")).unwrap();
    // Not an authentication fixture: deliberately recognizable stored bytes.
    let id = directory
        .insert(
            "alice".into(),
            UserRecord {
                salt: [0x61; 16],
                stored_key: StoredKey([0x72; 32]),
                server_key: Zeroizing::new([0x73; 32]),
                kdf_params: KdfParams {
                    memory_kb: 19_456,
                    time: 2,
                    parallelism: 1,
                    argon2_version: 0x13,
                },
                tickets_invalid_before_ns: 123,
            },
        )
        .unwrap();
    drop(directory);
    let mut projection = Projection::new(root.path()).unwrap();
    let owner = i64::try_from(principal64(id)).unwrap();
    let record: QueryValue = setting_map(owner, 0o700);
    let (owner, group, mode) = projection
        .meta(&record, resource("app", None, None, None))
        .unwrap();
    assert_eq!(owner.as_deref(), Some("alice"));
    assert_eq!(group, None);
    assert_eq!(mode, 0o700);
    let identity = projection.identities.get("alice").unwrap();
    assert_eq!(identity.kind, IdentityKind::User);
    assert!(identity.disabled_on_import);
    let bytes = encode_canonical(&PortableItem::Identity(identity.clone())).unwrap();
    for secret in [
        vec![0x61; 16],
        vec![0x72; 32],
        vec![0x73; 32],
        b"kdf_params".to_vec(),
        b"superuser".to_vec(),
        b"tickets_invalid_before_ns".to_vec(),
    ] {
        assert!(!bytes.windows(secret.len()).any(|part| part == secret));
    }
    let unresolved: QueryValue = setting_map(999, 0);
    assert!(projection
        .meta(&unresolved, resource("other", None, None, None))
        .is_err());
}

#[test]
fn verifier_io_checks_cancellation_instead_of_reading_successfully() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("input");
    fs::write(&path, b"content").unwrap();
    let cancel = CancellationToken::new();
    let mut reader = CheckedIo::new(
        File::open(&path).unwrap(),
        &cancel,
        CheckedIo::<File>::deadline(),
    );
    cancel.cancel();
    assert!(reader.read(&mut [0; 1]).is_err());
    let mut writer = CheckedIo::new(Vec::new(), &cancel, CheckedIo::<File>::deadline());
    assert!(writer.write_all(b"partial frame").is_err());
    let (inner, _) = writer.into_parts();
    assert!(inner.is_empty());
}

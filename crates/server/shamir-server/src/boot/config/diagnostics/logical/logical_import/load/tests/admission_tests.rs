use std::collections::BTreeMap;

use shamir_sync::replication_seed::{AclItem, DatabaseItem, LogicalValue, ResourceRef, TableItem};
use tokio_util::sync::CancellationToken;

use super::super::super::{import, LogicalImportArgs, LogicalImportError};
use super::super::preflight::validate_acls;

#[test]
fn logical_import_entry_rejects_portability_rules_before_target_mutation() {
    let root = tempfile::tempdir().unwrap();
    for (name, rule) in [
        ("CON", "Windows device name"),
        ("con.txt", "Windows device name"),
        ("ending.", "dot or space"),
        ("ending ", "dot or space"),
    ] {
        let args = LogicalImportArgs {
            input: root.path().join("does-not-exist.dump"),
            target: root.path().join(name),
            schema_only: false,
            as_db: Some(name.to_owned()),
        };
        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(import(args, CancellationToken::new()))
            .expect_err("portable-invalid target name must refuse before inspecting input");
        assert!(matches!(
            error,
            LogicalImportError::Engine(shamir_db::DbError::Validation(_))
        ));
        assert!(error.to_string().contains(rule), "{name:?}: {error}");
    }
}

#[test]
fn logical_import_entry_accepts_system_and_ordinary_name_rules() {
    let root = tempfile::tempdir().unwrap();
    for name in ["system", "source", "Source"] {
        let args = LogicalImportArgs {
            input: root.path().join("does-not-exist.dump"),
            target: root.path().join(format!("target-{name}")),
            schema_only: false,
            as_db: Some(name.to_owned()),
        };
        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(import(args, CancellationToken::new()))
            .expect_err("missing artifact prevents a full import after name admission");
        assert!(
            !matches!(
                error,
                LogicalImportError::Engine(shamir_db::DbError::Validation(_))
            ),
            "{name:?} was refused at name admission: {error}"
        );
        assert!(
            matches!(error, LogicalImportError::Artifact(_)),
            "{name:?}: {error}"
        );
    }
}

#[test]
fn acl_table_validation_rejects_separator_collision() {
    let database = DatabaseItem {
        name: "db".into(),
        owner: None,
        group: None,
        mode: 0o755,
        settings: Vec::new(),
    };
    let table = TableItem {
        repository: "a/b".into(),
        name: "c".into(),
        enable_indexes: false,
        schema_version: 0,
        schema: LogicalValue::Null,
        schema_validator: None,
        buffer_ttl_ms: None,
        buffer_settings: None,
        retention: None,
        owner: None,
        group: None,
        mode: 0o755,
    };
    let tables = BTreeMap::from([("a/b/c".to_owned(), table)]);
    let acl = AclItem {
        resource: ResourceRef {
            database: "db".into(),
            repository: Some("a".into()),
            table: Some("b/c".into()),
            object: None,
        },
        owner: None,
        group: None,
        mode: 0o755,
        grants: Vec::new(),
    };
    let acls = BTreeMap::from([(
        vec!["db".into(), "a".into(), "b/c".into(), String::new()],
        acl,
    )]);

    let error = validate_acls(&database, &BTreeMap::new(), &tables, &[], &acls).unwrap_err();
    assert!(error.to_string().contains("does not resolve"), "{error}");
}

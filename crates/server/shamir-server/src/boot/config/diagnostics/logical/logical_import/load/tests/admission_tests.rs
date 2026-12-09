use tokio_util::sync::CancellationToken;

use super::super::super::{import, LogicalImportArgs, LogicalImportError};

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

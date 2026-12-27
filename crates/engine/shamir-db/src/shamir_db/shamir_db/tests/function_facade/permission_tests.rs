use super::support::{echo_variant_wasm, echo_wasm, put_row, stored_row, tamper_row};
use crate::access::{Action, Actor, ResourceMeta, ResourcePath};
use crate::shamir_db::shamir_db::{ArtifactKind, KIND_FIELD};
use crate::shamir_db::{FunctionState, ShamirDb};
use crate::DbError;
use shamir_types::types::value::QueryValue;

const OWNER: Actor = Actor::User(1);
const OTHER: Actor = Actor::User(2);

async fn db_with_private_function() -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("init");
    db.create_function_from_wasm_as("f", &echo_wasm(), false, OWNER)
        .await
        .expect("create as owner");
    db
}

fn path_of(name: &str) -> ResourcePath {
    ResourcePath::Function {
        name: name.to_string(),
    }
}

#[tokio::test]
async fn absent_legacy_row_is_not_a_registry_only_function() {
    let db = ShamirDb::init_memory().await.expect("init");
    put_row(&db, "legacy", &echo_wasm(), vec![]).await;
    let row = stored_row(&db, "legacy").await;
    db.load_functions_at_boot(&[row]).await.expect("boot");
    let binding = db.functions().capture("legacy").expect("legacy binding");
    assert_eq!(binding.artifact_id(), None);
    db.system_store()
        .remove_function("legacy")
        .await
        .expect("remove only the row");
    assert!(matches!(
        db.describe_function_as("legacy", OTHER).await,
        Err(DbError::NotFound(_))
    ));
    assert_eq!(
        db.describe_function_as("argon2id", OTHER)
            .await
            .expect("builtin")
            .lang,
        "native"
    );
}

#[tokio::test]
async fn describe_needs_read_on_the_function() {
    let db = db_with_private_function().await;

    let err = db
        .describe_function_as("f", OTHER)
        .await
        .expect_err("other user must be denied");

    assert!(err.to_string().contains("access denied"), "got: {err}");
    assert_eq!(
        db.describe_function_as("f", OWNER)
            .await
            .expect("owner")
            .name,
        "f"
    );
    assert_eq!(
        db.describe_function_as("f", Actor::System)
            .await
            .expect("system")
            .name,
        "f"
    );
}

#[tokio::test]
async fn export_needs_write_on_the_function() {
    let db = db_with_private_function().await;

    let err = db
        .export_function_as("f", OTHER)
        .await
        .expect_err("other user must be denied");

    assert!(err.to_string().contains("access denied"), "got: {err}");
    let export = db.export_function_as("f", OWNER).await.expect("owner");
    assert_eq!(export.bytes, echo_wasm());
}

#[tokio::test]
async fn read_only_other_may_describe_but_export_needs_write_bit() {
    let db = db_with_private_function().await;
    let meta = |mode| ResourceMeta {
        owner: OWNER,
        group: None,
        mode,
    };

    db.set_resource_meta(&path_of("f"), &meta(0o744))
        .await
        .expect("set 0o744");
    assert_eq!(
        db.describe_function_as("f", OTHER)
            .await
            .expect("read")
            .name,
        "f"
    );
    let err = db
        .export_function_as("f", OTHER)
        .await
        .expect_err("read-only other cannot export");
    assert!(err.to_string().contains("access denied"), "got: {err}");

    db.set_resource_meta(&path_of("f"), &meta(0o766))
        .await
        .expect("set 0o766");
    let export = db.export_function_as("f", OTHER).await.expect("write bit");
    assert_eq!(export.bytes, echo_wasm());
}

#[tokio::test]
async fn denial_is_access_denied_not_not_found() {
    let db = db_with_private_function().await;

    let missing = db
        .describe_function_as("missing", Actor::System)
        .await
        .expect_err("missing name");
    let denied = db
        .describe_function_as("f", OTHER)
        .await
        .expect_err("private function");

    assert!(matches!(missing, DbError::NotFound(_)), "got: {missing}");
    assert!(!matches!(denied, DbError::NotFound(_)), "got: {denied}");
    assert!(
        denied.to_string().contains("access denied"),
        "got: {denied}"
    );
}

#[tokio::test]
async fn replacing_a_corrupt_function_needs_write() {
    let db = db_with_private_function().await;
    tamper_row(&db, "f", &echo_variant_wasm()).await;
    assert!(db.export_function("f").await.is_err());
    assert!(matches!(
        db.describe_function("f").await.expect("describe").state,
        FunctionState::Corrupt { .. }
    ));

    let denied = db
        .create_function_from_wasm_as("f", &echo_wasm(), true, OTHER)
        .await;
    assert!(denied.is_err(), "non-writer must not replace");
    assert!(matches!(
        db.describe_function("f").await.expect("describe").state,
        FunctionState::Corrupt { .. }
    ));

    db.create_function_from_wasm_as("f", &echo_wasm(), true, OWNER)
        .await
        .expect("owner replaces");
    assert_eq!(
        db.describe_function("f").await.expect("describe").state,
        FunctionState::Loaded
    );
}

#[tokio::test(flavor = "current_thread")]
async fn private_creation_rechecks_export_and_describe_after_the_writer() {
    let db = db_with_private_function().await;
    let store = db.system_store();
    let row = stored_row(&db, "f").await;
    store
        .remove_function("f")
        .await
        .expect("leave registry entry live");
    let private = ResourceMeta::owned_enforced(OWNER);
    let mut create = Box::pin(store.save_function("f", &row, &private));
    let mut export = Box::pin(db.export_function_as("f", OTHER));
    let mut describe = Box::pin(db.describe_function_as("f", OTHER));

    tokio::task::yield_now().await;
    // The writer owns the mutex, but its spawned task cannot invalidate the
    // absent snapshot until we yield. Both full reads queue behind it.
    assert!(futures::poll!(&mut create).is_pending());
    store.reset_function_catalogue_reads();
    assert!(futures::poll!(&mut export).is_pending());
    assert!(futures::poll!(&mut describe).is_pending());
    // Only service reads count before the writer releases the lock.
    assert_eq!(store.function_catalogue_read_count(), 2);
    create.await.expect("publish private row");
    let (export, describe) = tokio::join!(export, describe);
    assert!(matches!(export, Err(DbError::Function(_))));
    assert!(matches!(describe, Err(DbError::Function(_))));
    assert_eq!(
        db.export_function_as("f", OWNER)
            .await
            .expect("owner")
            .bytes,
        echo_wasm()
    );
    assert_eq!(
        db.describe_function_as("f", OWNER)
            .await
            .expect("owner")
            .byte_size,
        Some(echo_wasm().len())
    );
}

#[tokio::test(flavor = "current_thread")]
async fn native_description_checks_new_row_but_allows_registry_only_functions() {
    let db = ShamirDb::init_memory().await.expect("init");
    db.register_fn("local", false, |_, _, _| async { Ok(QueryValue::Null) })
        .expect("register");
    assert_eq!(
        db.describe_function_as("local", OTHER)
            .await
            .expect("no row")
            .lang,
        "native"
    );
    assert!(matches!(
        db.export_function_as("local", OTHER).await,
        Err(DbError::NotFound(_))
    ));

    let private = ResourceMeta::owned_enforced(OWNER);
    let mut row = private.to_query_value();
    if let QueryValue::Map(fields) = &mut row {
        fields.insert("name".into(), QueryValue::Str("local".into()));
        fields.insert(KIND_FIELD.into(), ArtifactKind::Native.as_query_value());
    }
    let store = db.system_store();
    let mut create = Box::pin(store.save_function("local", &row, &private));
    let mut describe = Box::pin(db.describe_function_as("local", OTHER));
    tokio::task::yield_now().await;
    assert!(futures::poll!(&mut create).is_pending());
    store.reset_function_catalogue_reads();
    assert!(futures::poll!(&mut describe).is_pending());
    assert_eq!(store.function_catalogue_read_count(), 1);
    create.await.expect("publish native row");
    assert!(matches!(describe.await, Err(DbError::Function(_))));
    assert_eq!(
        db.describe_function_as("local", OWNER)
            .await
            .expect("owner")
            .lang,
        "native"
    );
}

#[tokio::test]
async fn full_row_gate_rejects_non_maps_and_malformed_modes() {
    let db = ShamirDb::init_memory().await.expect("init");
    let mut malformed = ResourceMeta::open().to_query_value();
    if let QueryValue::Map(fields) = &mut malformed {
        fields.insert("mode".into(), QueryValue::Null);
    }
    for action in [Action::Read, Action::Write] {
        for row in [&QueryValue::Null, &malformed] {
            assert!(db
                .authorize_function_row(&OTHER, &path_of("f"), action, row)
                .await
                .is_err());
        }
    }
}

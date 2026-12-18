//! Server-wide function-family admission while a registration holds the gate.

use shamir_query_types::read::OpSlot;
use std::collections::BTreeSet;

use shamir_query_builder::{apply_application_schema_migration, batch::Batch};
use shamir_query_types::admin::types::schema_migration::SchemaMigrationApplyRequest;
use shamir_types::access::{ResourceMeta, ResourcePath};

use super::super::helpers::{on_big_stack, reply_value};
use super::helpers::{
    apply_request, body, bounded, create_function, history, identity, persistent_owner_db,
    run_apply, DB, OWNER,
};
use crate::query::batch::BatchError;
use crate::shamir_db::shamir_db::pause_next_function_registration_for_test;
use crate::types::value::QueryValue;
use crate::ShamirDb;

const OTHER_DB: &str = "otherdb";
const OTHER_FUNCTION: &str = "other_function";

async fn apply_on_other_db(
    db: &ShamirDb,
    request: SchemaMigrationApplyRequest,
) -> Result<QueryValue, BatchError> {
    let mut batch = Batch::new();
    batch.op("apply", apply_application_schema_migration(request));
    let request = batch.to_request_via_msgpack().unwrap();
    let response = bounded(
        "execute on other database",
        db.execute_as(OWNER, OTHER_DB, &request),
    )
    .await?;
    Ok(reply_value(&response.results[&OpSlot(0)].records[0]))
}

fn outcome(result: &Result<QueryValue, BatchError>) -> &str {
    match result {
        Ok(value) => value["status"].as_str().expect("apply status"),
        Err(error) => error.code().expect("stable apply error code"),
    }
}

#[test]
fn function_migrations_on_two_databases_share_a_server_wide_gate() {
    on_big_stack(|| async {
        let (_dir, db) = persistent_owner_db().await;
        bounded("create other database", db.create_db(OTHER_DB))
            .await
            .unwrap();
        bounded(
            "set other database metadata",
            db.set_resource_meta(
                &ResourcePath::database(OTHER_DB),
                &ResourceMeta {
                    owner: OWNER,
                    group: None,
                    mode: 0o700,
                },
            ),
        )
        .await
        .unwrap();
        // Both migrations contain only function operations; neither needs a repo on OTHER_DB.
        let first_target = bounded("read first database identity", identity(&db)).await;
        let other_target = bounded(
            "read competing database identity",
            db.system_store().schema_migration_identity(OTHER_DB),
        )
        .await
        .unwrap();
        assert_ne!(first_target, other_target);
        let first = body("first-function", 1, [create_function("first_function")]);
        let other = body("other-function", 1, [create_function(OTHER_FUNCTION)]);
        let first_request = apply_request(first_target, None, 0, &first);
        let other_request = apply_request(other_target, None, 0, &other);
        let pristine = bounded("read initial competing history", history(&db, other_target)).await;

        let (entered, release) = pause_next_function_registration_for_test(&db);
        let (first_result, (competing, other_during_pause, other_row_during_pause)) = tokio::join!(
            bounded("apply first migration", run_apply(&db, first_request)),
            async {
                bounded("wait for registration pause", entered.notified()).await;
                assert_eq!(db.schema_migration_gate_generation(DB), Some(1));
                let competing = bounded(
                    "apply competing migration",
                    apply_on_other_db(&db, other_request.clone()),
                )
                .await;
                let other_during_pause =
                    bounded("read history during pause", history(&db, other_target)).await;
                let other_row_during_pause = bounded(
                    "read function during pause",
                    db.system_store().load_function(OTHER_FUNCTION),
                )
                .await
                .unwrap();
                release.notify_one();
                (competing, other_during_pause, other_row_during_pause)
            }
        );

        assert_eq!(
            BTreeSet::from([outcome(&first_result), outcome(&competing)]),
            BTreeSet::from(["applied", "schema_migration_in_progress"]),
        );
        assert_eq!(other_during_pause, pristine);
        assert_eq!(
            bounded(
                "check competing history remains unchanged",
                history(&db, other_target),
            )
            .await,
            pristine
        );
        assert!(other_row_during_pause.is_none());
        assert!(db.schema_migration_gate_generation(OTHER_DB).is_none());
        assert_eq!(
            bounded("read completed first history", history(&db, first_target))
                .await
                .applied
                .len(),
            1
        );

        let retry = bounded(
            "retry competing migration",
            apply_on_other_db(&db, other_request),
        )
        .await;
        assert_eq!(outcome(&retry), "applied");
        assert_eq!(
            bounded(
                "verify applied competing migration history",
                history(&db, other_target),
            )
            .await
            .applied
            .len(),
            1
        );
        assert!(bounded(
            "read competing function after apply",
            db.system_store().load_function(OTHER_FUNCTION)
        )
        .await
        .unwrap()
        .is_some());
    });
}

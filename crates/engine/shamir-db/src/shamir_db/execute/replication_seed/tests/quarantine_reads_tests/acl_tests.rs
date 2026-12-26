//! S5c-X #2630 — authorization precedes quarantine: `tx_begin_as` checks the
//! ACL first, so a user who may read the database but NOT the destination
//! repo is answered exactly like an absent repo — never with
//! `resync_required` (a closed repo does not tell of its quarantine); the
//! authorized `Actor::System` still gets the typed refusal.

use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::ShamirDb;
use shamir_query_types::batch::BatchError;

use super::{quarantine, seed_row};

/// Like `setup` in the sibling `cases.rs`, but the repos are registered
/// through the `ShamirDb` facade (`ShamirDb::add_repo`) — the
/// catalogue-persisted registration production performs. ACL-path tests
/// mutate per-repo `ResourceMeta` (`ResourcePath::store`), which must
/// land on a catalogue-registered repo, not the raw `DbInstance::add_repo`
/// setup.
async fn setup_catalogued() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    for repo in ["main", "side"] {
        shamir
            .add_repo(
                "testdb",
                RepoConfig::new(repo, BoxRepoFactory::in_memory())
                    .add_table(crate::engine::table::TableConfig::new("users")),
            )
            .await
            .unwrap();
    }
    shamir
}

/// A closed destination is indistinguishable from a missing one, and neither
/// leaks the quarantine marker; the authorized system actor does hit it.
#[tokio::test]
async fn t16_tx_begin_as_rights_before_quarantine() {
    let shamir = setup_catalogued().await;
    seed_row(&shamir).await;
    quarantine(&shamir, "sub", "prof", "main").await;
    // Database readable by everyone; the destination repo closed to users.
    shamir
        .set_resource_meta(&ResourcePath::database("testdb"), &ResourceMeta::open())
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &ResourcePath::store("testdb", "main"),
            &ResourceMeta::owned_enforced(Actor::System),
        )
        .await
        .unwrap();

    let Err(closed) = shamir
        .tx_begin_as(Actor::User(42), "testdb", "main", "snapshot")
        .await
    else {
        panic!("a closed destination must deny the unauthorized actor");
    };
    let Err(missing) = shamir
        .tx_begin_as(Actor::User(42), "testdb", "nope", "snapshot")
        .await
    else {
        panic!("a missing repo must deny the unauthorized actor");
    };
    assert_ne!(closed.code(), Some("resync_required"));
    // Same variant AND same code: the closed repo answers as an absent one.
    assert!(
        matches!(
            (&closed, &missing),
            (BatchError::QueryError { .. }, BatchError::QueryError { .. })
        ),
        "closed={closed}, missing={missing}"
    );
    assert_eq!(closed.code(), missing.code());

    let Err(err) = shamir
        .tx_begin_as(Actor::System, "testdb", "main", "snapshot")
        .await
    else {
        panic!("an authorized actor must hit the quarantine refusal");
    };
    assert_eq!(err.code(), Some("resync_required"), "{err}");
}

use std::collections::BTreeMap;

use serde::Serialize;

use crate::admin::types::repl_ops::SeedRepositoryStatus;
use crate::admin::{CreatePublicationOp, CreateSubscriptionOp, ReplScope};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::repl::{ReplRepoInfo, ReplResponse};

/// Old-protocol fixtures: the shapes peers sent before the additive fields.
#[derive(Serialize)]
struct LegacyRepo {
    db: &'static str,
    repo: &'static str,
    current_version: u64,
    journal_floor: u64,
}

/// Payload of the old `Hello` reply, numeric variant id 0.
#[derive(Serialize)]
struct LegacyHello {
    leader_epoch: u64,
    repos: Vec<LegacyRepo>,
}

#[derive(Serialize)]
struct LegacySubscription {
    create_subscription: &'static str,
    upstream: &'static str,
    publication: &'static str,
    profile: &'static str,
}

#[test]
fn future_publication_fields_are_ignored_in_replication_response() {
    // Numeric frame {0: Hello{0: epoch, 1: [repo{.., 10: [publication]}]}}; member 99 is a
    // future member of the publication and of its scope.
    let map = |members: Vec<(u64, rmpv::Value)>| {
        rmpv::Value::Map(
            members
                .into_iter()
                .map(|(id, value)| (rmpv::Value::from(id), value))
                .collect(),
        )
    };
    let scope = map(vec![(0, "app".into()), (99, true.into())]);
    let publication = map(vec![
        (0, "pub".into()),
        (1, rmpv::Value::Array(vec![scope])),
        (99, true.into()),
    ]);
    let repo = map(vec![
        (0, "app".into()),
        (1, "main".into()),
        (2, 10_u64.into()),
        (3, 0_u64.into()),
        (10, rmpv::Value::Array(vec![publication])),
    ]);
    let hello = map(vec![(0, 1_u64.into()), (1, rmpv::Value::Array(vec![repo]))]);
    let bytes = rmp_serde::to_vec(&map(vec![(0, hello)])).unwrap();
    let decoded: ReplResponse = wire_decode(&bytes).unwrap();
    let ReplResponse::Hello { repos, .. } = decoded else {
        panic!("Hello");
    };
    assert_eq!(repos[0].publications[0].create_publication, "pub");
    assert_eq!(repos[0].publications[0].scopes[0].db, "app");
}

/// Serde round-trip test: the subject is the wire format itself.
#[test]
fn legacy_hello_and_subscription_decode_defaults_and_new_metadata_roundtrips() {
    let legacy = BTreeMap::from([(
        0_u64,
        LegacyHello {
            leader_epoch: 1,
            repos: vec![LegacyRepo {
                db: "app",
                repo: "main",
                current_version: 10,
                journal_floor: 0,
            }],
        },
    )]);
    let old: ReplResponse = wire_decode(&wire_encode(&legacy).unwrap()).unwrap();
    let ReplResponse::Hello { repos, .. } = old else {
        panic!("Hello");
    };
    assert!(repos[0].schema_digest.is_none());
    assert!(repos[0].settled_version.is_none());
    assert!(repos[0].publications.is_empty());
    let legacy = LegacySubscription {
        create_subscription: "sub",
        upstream: "peer",
        publication: "pub",
        profile: "prof",
    };
    let subscription: CreateSubscriptionOp =
        rmp_serde::from_slice(&rmp_serde::to_vec_named(&legacy).unwrap()).unwrap();
    assert!(!subscription.paused);
    let paused = CreateSubscriptionOp {
        paused: true,
        ..subscription
    };
    let bytes = rmp_serde::to_vec_named(&paused).unwrap();
    assert_eq!(
        rmp_serde::from_slice::<CreateSubscriptionOp>(&bytes).unwrap(),
        paused
    );
    let info = ReplRepoInfo {
        tables: Vec::new(),
        db: "app".into(),
        repo: "main".into(),
        current_version: 10,
        journal_floor: 0,
        repo_lineage_id: Some([1; 16]),
        history_epoch: Some(2),
        gap_first: Some(1),
        gap_through: Some(10),
        schema_digest: Some("b".repeat(64)),
        settled_version: Some(10),
        publications: vec![CreatePublicationOp {
            create_publication: "pub".into(),
            scopes: vec![ReplScope {
                db: "app".into(),
                repo: Some("main".into()),
                table: None,
            }],
        }],
    };
    let empty = BTreeMap::<String, String>::new();
    let status: SeedRepositoryStatus =
        rmp_serde::from_slice(&rmp_serde::to_vec_named(&empty).unwrap()).unwrap();
    assert_eq!(status, SeedRepositoryStatus::default());
    let status = SeedRepositoryStatus {
        upstream_bookmark: Some(73),
        next_pull_version: Some(74),
        local_baseline_version: Some(1),
        local_consistent_version: Some(2),
        subscription_state: Some("paused".into()),
        ..status
    };
    let bytes = rmp_serde::to_vec_named(&status).unwrap();
    assert_eq!(
        rmp_serde::from_slice::<SeedRepositoryStatus>(&bytes).unwrap(),
        status
    );
    let bytes = rmp_serde::to_vec_named(&info).unwrap();
    assert_eq!(rmp_serde::from_slice::<ReplRepoInfo>(&bytes).unwrap(), info);
}

/// Named-only classification proof for the legacy DTO (S8 graduation): in
/// WIRE mode the derived encoding round-trips through the strict reader,
/// but a reply-record ID 8 body NEVER decodes as this type — the legacy
/// DTO is unreachable from the live roots including the live ID 8 slot
/// (`SeedSubscriptionLiveStatus` is its payload). This is the codec-call
/// evidence of the plain-struct drift proof in the ledger.
#[test]
fn legacy_status_dto_round_trips_in_wire_mode_and_never_the_id8_slot() {
    let status = SeedRepositoryStatus {
        upstream_bookmark: Some(73),
        next_pull_version: Some(74),
        local_baseline_version: Some(1),
        local_consistent_version: Some(2),
        subscription_state: Some("paused".into()),
        ..SeedRepositoryStatus::default()
    };
    let bytes = wire_encode(&status).expect("wire encode");
    let decoded: SeedRepositoryStatus = wire_decode(&bytes).expect("wire decode");
    assert_eq!(decoded, status, "the derived wire form round-trips");

    // The empty ID 8 envelope (`8108810090`, shared vector
    // typed-reply-seed-status-empty-envelope) is not a legacy DTO body.
    let slot = [0x81, 0x08, 0x81, 0x00, 0x90];
    assert!(
        wire_decode::<SeedRepositoryStatus>(&slot).is_err(),
        "a reply-record ID 8 body never decodes as the legacy DTO"
    );
}

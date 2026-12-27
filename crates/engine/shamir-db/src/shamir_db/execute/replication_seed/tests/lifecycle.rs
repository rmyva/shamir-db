#![cfg(unix)]

use std::sync::Arc;

use async_trait::async_trait;
use shamir_engine::meta::repl::bookmark_v3::{save_bookmark_v3, BookmarkV3};
use shamir_engine::meta::repo_identity::RepoIdentity;
use shamir_engine::repo::{BoxRepoFactory, RepoConfig, SeedImageWriter};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    list_subscriptions, paused_subscription, repl_scope, replication_profile, replication_status,
};
use shamir_query_types::admin::{
    ReplDirection, ReplMode, ReplScope, ReplStream, SeedInstallationState,
    SeedRepositoryLiveStatus, SeedStatusRow, SeedSubscriptionLiveStatus, SubAction,
};
use shamir_query_types::batch::{BatchOp, ExecPolicy};
use shamir_query_types::read::query_record::QueryRecord;
use shamir_query_types::read::{OpSlot, TypedReplyDto};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::repl::ReplResponse;
use shamir_types::types::value::QueryValue;

use super::super::catalogue::rows;
use super::validation::{hello, list_subscriptions_receipt, receipt, to_hex, MetadataCase};
use crate::access::Actor;
use crate::{AdminExecOptions, ResumeProbe, SeedRefusal, ShamirDb};

struct Probe(ReplResponse);
#[async_trait]
impl ResumeProbe for Probe {
    async fn hello(&self, _: &str) -> Result<ReplResponse, SeedRefusal> {
        Ok(self.0.clone())
    }
}

pub(super) async fn home(complete: bool) -> ShamirDb {
    let home = ShamirDb::init_memory().await.unwrap();
    home.create_db("app").await.expect("create_db");
    home.add_repo("app", RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .unwrap();
    let repo = home.get_db("app").unwrap().get_repo("main").unwrap();
    let _writer = SeedImageWriter::begin(repo, receipt(), Vec::new())
        .await
        .unwrap();
    if complete {
        _writer.finish(&[]).await.unwrap();
    }
    let mut batch = Batch::new();
    batch.id(1);
    batch.op(
        "profile",
        replication_profile("prof").stream(
            repl_scope("app").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    home.execute("app", &batch.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    home
}

async fn create(home: &ShamirDb) {
    let mut batch = Batch::new();
    batch.id(2);
    batch.op("sub", paused_subscription("sub", "peer", "pub", "prof"));
    home.execute("app", &batch.try_build().expect("batch request encoding"))
        .await
        .unwrap();
}

/// Metadata refusals are observed through the real repository and catalogue;
/// refusal must leave the complete subscription row byte-for-byte unchanged.
#[tokio::test]
async fn resume_refusal_does_not_mutate_and_recreate_still_checks_repository_receipt() {
    let home = home(true).await;
    create(&home).await;
    let before = rows(&home, "subscriptions").await.unwrap().remove(0);
    let mut local_wrong = before.clone();
    if let crate::types::value::QueryValue::Map(fields) = &mut local_wrong {
        fields.insert(
            "profile".into(),
            crate::types::value::QueryValue::Str("missing-profile".into()),
        );
    }
    assert_eq!(
        home.validate_seed_resume(&local_wrong).await,
        Err(SeedRefusal::WrongScope)
    );
    assert_eq!(rows(&home, "subscriptions").await.unwrap()[0], before);
    let cases: &[MetadataCase] = &[
        (|r| r.repo_lineage_id = None, SeedRefusal::MissingIdentity),
        (
            |r| r.repo_lineage_id = Some([9; 16]),
            SeedRefusal::WrongIdentity,
        ),
        (
            |r| r.history_epoch = Some(99),
            SeedRefusal::WrongHistoryEpoch,
        ),
        (|r| r.schema_digest = None, SeedRefusal::WrongSchema),
        (|r| r.publications.clear(), SeedRefusal::WrongPublication),
        (
            |r| r.publications[0].scopes[0].repo = Some("other".into()),
            SeedRefusal::WrongScope,
        ),
        (
            |r| r.gap_through = Some(11),
            SeedRefusal::HorizonAboveBookmark,
        ),
        (
            |r| r.settled_version = Some(9),
            SeedRefusal::SourceRegression,
        ),
    ];
    for (mutate, reason) in cases {
        let mut response = hello();
        if let ReplResponse::Hello { repos, .. } = &mut response {
            mutate(&mut repos[0]);
        }
        home.set_replication_resume_probe(Arc::new(Probe(response)));
        assert_eq!(
            home.validate_seed_resume_action(&before, &SubAction::Resume)
                .await,
            Err(*reason)
        );
        assert_eq!(rows(&home, "subscriptions").await.unwrap()[0], before);
    }
    let mut wrong = hello();
    if let ReplResponse::Hello { repos, .. } = &mut wrong {
        repos[0].repo_lineage_id = Some([9; 16]);
    }
    home.set_replication_resume_probe(Arc::new(Probe(wrong)));
    assert_eq!(
        home.validate_seed_resume_action(&before, &SubAction::Resume)
            .await,
        Err(SeedRefusal::WrongIdentity)
    );
    assert_eq!(rows(&home, "subscriptions").await.unwrap()[0], before);
    let mut recreated = before.clone();
    if let crate::types::value::QueryValue::Map(fields) = &mut recreated {
        fields.shift_remove("seed_receipt");
    }
    assert_eq!(
        home.validate_seed_resume(&recreated).await,
        Err(SeedRefusal::WrongIdentity)
    );
    home.set_replication_resume_probe(Arc::new(Probe(hello())));
    assert_eq!(home.validate_seed_resume(&before).await, Ok(()));
    let status = home.seed_status_rows(vec![before]).await.unwrap();
    let SeedStatusRow::Repository(row) = &status[0] else {
        panic!("a resolved repo expands to the repository row variant");
    };
    assert_eq!(row.upstream_bookmark, Some(10));
    assert_eq!(row.next_pull_version, Some(11));
    assert_eq!(row.local_baseline_version, Some(1));
    assert_eq!(row.local_consistent_version, Some(1));
    assert_eq!(row.subscription_state, "paused");
    let executor = crate::shamir_db::execute::admin_dispatch::ShamirAdminExecutor {
        shamir: home.clone(),
        db_name: "app".into(),
        actor: crate::access::Actor::System,
        repo_admin_observer: None,
        pinned: Default::default(),
        claim: Default::default(),
    };
    executor
        .handle_drop_subscription(&shamir_query_types::admin::DropSubscriptionOp {
            drop_subscription: "sub".into(),
            hmac: None,
            confirm_quarantine: false,
        })
        .await
        .unwrap();
    create(&home).await;
    let recreated_row = rows(&home, "subscriptions").await.unwrap().remove(0);
    assert_eq!(home.validate_seed_resume(&recreated_row).await, Ok(()));
    let mut wrong = hello();
    if let ReplResponse::Hello { repos, .. } = &mut wrong {
        repos[0].repo_lineage_id = Some([9; 16]);
    }
    home.set_replication_resume_probe(Arc::new(Probe(wrong)));
    let refused = executor
        .handle_alter_subscription(&shamir_query_types::admin::AlterSubscriptionOp {
            alter_subscription: "sub".into(),
            action: SubAction::Resume,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(refused, crate::query::batch::BatchError::QueryError { code: Some(code), .. } if code == "seed_wrong_identity")
    );
    assert_eq!(
        rows(&home, "subscriptions").await.unwrap()[0]["state"].as_str(),
        Some("paused")
    );
    home.set_replication_resume_probe(Arc::new(Probe(hello())));
    executor
        .handle_alter_subscription(&shamir_query_types::admin::AlterSubscriptionOp {
            alter_subscription: "sub".into(),
            action: SubAction::Resume,
        })
        .await
        .unwrap();
    let active = rows(&home, "subscriptions").await.unwrap().remove(0);
    assert_eq!(active["state"].as_str(), Some("active"));
    assert_eq!(
        active["seed_resume_validated"],
        crate::types::value::QueryValue::Bool(true)
    );
}

#[tokio::test]
async fn bookmark_overflow_and_competing_owner_refuse_without_mutation() {
    let home = home(true).await;
    create(&home).await;
    let before = rows(&home, "subscriptions").await.unwrap().remove(0);
    let mut competing = before.clone();
    if let crate::types::value::QueryValue::Map(fields) = &mut competing {
        fields.insert(
            "name".into(),
            crate::types::value::QueryValue::Str("other".into()),
        );
    }
    super::super::catalogue::persist(&home, competing)
        .await
        .unwrap();
    assert_eq!(
        home.validate_seed_resume(&before).await,
        Err(SeedRefusal::CompetingOwner)
    );
    assert!(rows(&home, "subscriptions")
        .await
        .unwrap()
        .iter()
        .any(|row| row == &before));
    let isolated = self::home(true).await;
    create(&isolated).await;
    let before = rows(&isolated, "subscriptions").await.unwrap().remove(0);
    let repo = isolated.get_db("app").unwrap().get_repo("main").unwrap();
    // PR6b-3: the bookmark lives only as a strict v3 record now; seed it
    // beyond any possible source version (u64::MAX) so the seed-resume
    // bookmark overflow guard refuses — the scenario's original intent.
    let info = repo.tx_info_store().await.unwrap();
    save_bookmark_v3(
        &info,
        &BookmarkV3 {
            fence: None,
            bookmark: u64::MAX,
            clean_through: None,
            outstanding_receipt: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        isolated.validate_seed_resume(&before).await,
        Err(SeedRefusal::BookmarkOverflow)
    );
    assert_eq!(rows(&isolated, "subscriptions").await.unwrap()[0], before);
}

#[tokio::test]
async fn incomplete_install_refuses_creation_without_subscription_mutation() {
    let home = home(false).await;
    let op = shamir_query_types::admin::CreateSubscriptionOp {
        create_subscription: "sub".into(),
        upstream: "peer".into(),
        publication: "pub".into(),
        profile: "prof".into(),
        paused: true,
    };
    let mut record = crate::types::value::QueryValue::Null;
    assert_eq!(
        home.bind_seed_creation(&op, &mut record).await,
        Err(SeedRefusal::IncompleteInstall)
    );
    assert!(rows(&home, "subscriptions").await.unwrap().is_empty());
    let mut fields = crate::types::common::new_map();
    fields.insert(
        "name".into(),
        crate::types::value::QueryValue::Str("sub".into()),
    );
    fields.insert(
        "profile".into(),
        crate::types::value::QueryValue::Str("prof".into()),
    );
    fields.insert(
        "upstream".into(),
        crate::types::value::QueryValue::Str("peer".into()),
    );
    fields.insert(
        "publication".into(),
        crate::types::value::QueryValue::Str("pub".into()),
    );
    fields.insert(
        "state".into(),
        crate::types::value::QueryValue::Str("paused".into()),
    );
    let record = crate::types::value::QueryValue::Map(fields);
    super::super::catalogue::persist(&home, record.clone())
        .await
        .unwrap();
    assert_eq!(
        home.validate_seed_resume(&record).await,
        Err(SeedRefusal::IncompleteInstall)
    );
    assert_eq!(rows(&home, "subscriptions").await.unwrap()[0], record);
}

// ── Replication status admin replies (#2072/#2073) ────────────────────
//
// Every entry answers `replication_status` with the typed reply-record ID 8
// (`TypedReplyDto::SeedRepositoryStatusLive`).
// Storage-derived leaves
// (fence identity, bookmark domain, consistent version, certified gap) are
// spliced from INDEPENDENT reads of the same repository state
// (`status_leaves`), so the oracles stay exact without depending on random
// lineage ids or unstable storage values.

/// The single positional record of a one-alias builder batch against the
/// routing database, cloned out of the real `BatchResponse`.
async fn builder_result_record(home: &ShamirDb, alias: &str, op: BatchOp) -> QueryRecord {
    let mut batch = Batch::new();
    batch.op(alias, op);
    let response = home
        .execute("app", &batch.try_build().expect("batch request encoding"))
        .await
        .expect("builder batch executes");
    let result = response
        .results
        .get(&OpSlot(0))
        .unwrap_or_else(|| panic!("batch lost alias {alias}"));
    assert!(!result.skipped, "batch alias {alias} was skipped");
    let [record] = result.records.as_slice() else {
        panic!("expected exactly one record for alias {alias}");
    };
    record.clone()
}

/// The storage-derived leaves of one repository row, read INDEPENDENTLY
/// from the repository the producer will also read — the fence identity,
/// the bookmark domain (including `next_pull_version`'s checked add), the
/// consistent version and the certified gap endpoints — each encoded
/// through the same production `to_qv` helper the producer uses
/// (`execute/core/helpers.rs`), so the byte oracle stays exact without
/// freezing random lineage bytes or unstable storage values.
async fn status_leaves(repo: &shamir_engine::repo::RepoInstance) -> Vec<QueryValue> {
    let info = repo.tx_info_store().await.expect("info store");
    let identity = shamir_engine::meta::repl_bookmark::load_fence_record(&info)
        .await
        .expect("fence read");
    let recorded = super::super::super::helpers::to_qv(&identity.map(|record| RepoIdentity {
        lineage_id: record.lineage_id,
        history_epoch: record.history_epoch,
    }))
    .expect("recorded identity encode");
    let observed =
        super::super::super::helpers::to_qv(&identity.and_then(|record| record.observed_identity))
            .expect("observed identity encode");
    let bookmark = repo.replication_bookmark().await.expect("bookmark read");
    let next = super::super::super::helpers::to_qv(&bookmark.checked_add(1))
        .expect("next pull version encode");
    let bookmark = super::super::super::helpers::to_qv(&bookmark).expect("bookmark encode");
    let consistent = super::super::super::helpers::to_qv(
        &repo.consistent_version().await.expect("consistent read"),
    )
    .expect("consistent encode");
    let gap = repo.certified_gap_interval().await.expect("gap read");
    let gap_first = super::super::super::helpers::to_qv(&gap.map(|(first, _)| first))
        .expect("gap first encode");
    let gap_through = super::super::super::helpers::to_qv(&gap.map(|(_, through)| through))
        .expect("gap through encode");
    vec![
        recorded,
        observed,
        bookmark,
        next,
        consistent,
        gap_first,
        gap_through,
    ]
}

/// Status vs list on an EMPTY catalogue: status answers the typed
/// reply-record ID 8 (the shared empty envelope bytes) and round-trip through
/// the strict reader decoder, while the list family answers with its OWN typed
/// id-11 receipt (also empty).
#[tokio::test]
async fn status_named_bytes_empty_match_list_and_freeze_the_envelope() {
    let home = home(false).await;
    let status = builder_result_record(&home, "status", replication_status()).await;
    let expected = QueryRecord::TypedReply(Box::new(TypedReplyDto::SeedRepositoryStatusLive(
        SeedSubscriptionLiveStatus {
            subscriptions: Vec::new(),
        },
    )));
    assert_eq!(status, expected, "status empty-catalogue record");
    let bytes = wire_encode(&status).expect("wire encode");
    assert_eq!(
        to_hex(&bytes),
        "8108810090",
        "empty ID 8 envelope (shared vector typed-reply-seed-status-empty-envelope)"
    );
    let decoded: QueryRecord = wire_decode(&bytes).expect("strict reader decode");
    assert_eq!(decoded, status, "producer bytes decode through the reader");
    let list = builder_result_record(&home, "list", list_subscriptions()).await;
    let subscriptions = &list_subscriptions_receipt(&list).subscriptions;
    assert_eq!(
        subscriptions.len(),
        0,
        "the empty catalogue is the empty list"
    );
}

/// Status vs list side by side on a RESOLVED repository row (repository
/// producer branch): status expands the catalogue record into
/// the typed repository row — receipt leaves pinned against independent
/// reads — while the named list arm carries its OWN typed id-11 receipt.
#[tokio::test]
async fn status_named_bytes_repository_row_side_by_side_with_list() {
    let home = home(true).await;
    create(&home).await;
    let repo = home.get_db("app").unwrap().get_repo("main").unwrap();
    let leaves = status_leaves(&repo).await;
    // Domain provenance for the spliced leaves (mirrors the fixed receipt:
    // source_version 10, local_baseline 1 — the values already asserted by
    // the resume test above).
    assert_eq!(leaves[2], QueryValue::Int(10), "upstream_bookmark");
    assert_eq!(leaves[3], QueryValue::Int(11), "next_pull_version");
    assert_eq!(leaves[4], QueryValue::Int(1), "local_consistent_version");
    let envelope = numeric_status(&home).await;
    let [row] = envelope.subscriptions.as_slice() else {
        panic!("one stream with a concrete repo");
    };
    let SeedStatusRow::Repository(typed) = row else {
        panic!("a resolved repo expands to the repository row variant");
    };
    assert_eq!(typed.db, "app");
    assert_eq!(typed.repo, "main");
    assert_eq!(typed.name, "sub");
    assert_eq!(typed.state, "paused");
    assert_eq!(typed.subscription_state, "paused");
    assert_eq!(typed.seed_source_version, Some(10), "fixed receipt");
    assert_eq!(typed.local_baseline_version, Some(1), "fixed receipt");
    assert_eq!(typed.installation_state, SeedInstallationState::Complete);
    // The named list arm carries the typed id-11 receipt echoing the SAME
    // paused subscription row the status arm expanded.
    let mut batch = Batch::new();
    batch.id(7);
    batch.op("list", list_subscriptions());
    let list_response = home
        .execute("app", &batch.try_build().expect("batch request encoding"))
        .await
        .expect("the named list arm carries its own typed id-11 receipt");
    let subscriptions =
        &list_subscriptions_receipt(&list_response.results[&OpSlot(0)].records[0]).subscriptions;
    assert_eq!(subscriptions.len(), 1, "sub is listed");
    assert_eq!(subscriptions[0].name, "sub");
    assert_eq!(subscriptions[0].state, "paused");
    let mut batch = Batch::new();
    batch.op("status", replication_status());
    let embedded = home
        .execute("app", &batch.try_build().expect("batch request encoding"))
        .await
        .expect("the embedded entry carries the typed id-8 receipt");
    let QueryRecord::TypedReply(reply) = &embedded.results[&OpSlot(0)].records[0] else {
        panic!("the embedded status arm must emit the typed reply-record ID 8");
    };
    let TypedReplyDto::SeedRepositoryStatusLive(embedded_envelope) = reply.as_ref() else {
        panic!("the typed reply record must carry the seed-status envelope");
    };
    assert_eq!(
        embedded_envelope, &envelope,
        "the embedded and network entries carry the same id-8 envelope"
    );
}

/// FALLBACK branch (missing profile): the record carries the unmodelled
/// `operator_note` key the typed projection explicitly refuses. The
/// persisted catalogue record keeps every field verbatim (content and key
/// order), while status refuses the row and the list arm
/// carries the typed id-11 receipt converting the modelled fields strictly
/// (the unmodelled `operator_note` key is ignored by the converter).
#[tokio::test]
async fn status_fallback_freezes_read_back_record_bytes() {
    let home = home(false).await;
    let mut fields = crate::types::common::new_map();
    fields.insert("name".into(), QueryValue::Str("sub2".into()));
    fields.insert("upstream".into(), QueryValue::Str("peer".into()));
    fields.insert("publication".into(), QueryValue::Str("pub".into()));
    fields.insert("profile".into(), QueryValue::Str("missing".into()));
    fields.insert("status_message".into(), QueryValue::Null);
    fields.insert("binding_version".into(), QueryValue::Int(1));
    fields.insert("binding_generation".into(), QueryValue::Int(1));
    let mut destination = crate::types::common::new_map();
    destination.insert("db".into(), QueryValue::Str("app".into()));
    destination.insert("repo".into(), QueryValue::Str("main".into()));
    fields.insert(
        "binding_destinations".into(),
        QueryValue::List(vec![QueryValue::Map(destination)]),
    );
    fields.insert("state".into(), QueryValue::Str("paused".into()));
    fields.insert("operator_note".into(), QueryValue::Str("watch".into()));
    let record = QueryValue::Map(fields);
    super::super::catalogue::persist(&home, record.clone())
        .await
        .unwrap();
    let stored = rows(&home, "subscriptions").await.unwrap();
    assert_eq!(stored.len(), 1, "one persisted subscription row");
    assert_eq!(
        stored[0], record,
        "the catalogue record is retained verbatim (fields intact)"
    );
    let QueryValue::Map(stored_fields) = &stored[0] else {
        panic!("the catalogue row must be a map, got {:?}", stored[0]);
    };
    let retained_keys: Vec<&str> = stored_fields.keys().map(String::as_str).collect();
    assert_eq!(
        retained_keys,
        vec![
            "name",
            "upstream",
            "publication",
            "profile",
            "status_message",
            "binding_version",
            "binding_generation",
            "binding_destinations",
            "state",
            "operator_note",
        ],
        "the catalogue record retains its declaration order"
    );
    let error = admin_record(&home, "status", replication_status())
        .await
        .expect_err("an unmodelled fallback row is refused in the numeric form");
    assert!(
        error
            .to_string()
            .contains("not representable in the numeric form"),
        "the refusal names the numeric projection, got: {error}"
    );
    // The named list arm carries the typed id-11 receipt: the persisted
    // catalogue record converts strictly, ignoring the unmodelled
    // `operator_note` key, with every modelled field verbatim.
    let mut batch = Batch::new();
    batch.id(7);
    batch.op("list", list_subscriptions());
    let list_response = home
        .execute("app", &batch.try_build().expect("batch request encoding"))
        .await
        .expect("the named list arm carries its own typed id-11 receipt");
    let subscriptions =
        &list_subscriptions_receipt(&list_response.results[&OpSlot(0)].records[0]).subscriptions;
    assert_eq!(subscriptions.len(), 1, "sub2 is listed");
    assert_eq!(subscriptions[0].name, "sub2");
    assert_eq!(subscriptions[0].upstream, "peer");
    assert_eq!(subscriptions[0].publication, "pub");
    assert_eq!(subscriptions[0].profile, "missing");
    assert_eq!(subscriptions[0].state, "paused");
    assert_eq!(
        subscriptions[0].status_message,
        Some(None),
        "explicit null is the inner None"
    );
}

/// Multi-stream profile: one typed repository row PER resolving stream, in
/// profile stream order, with the same subscription name on both rows. The
/// home is fresh and UNSEEDED on purpose: `bind_seed_creation` refuses a
/// multi-stream profile over a repo that already carries a seed receipt
/// (`matches_scope` demands exactly one stream — CI fork PR 331 observed
/// `seed_wrong_scope`), so both streams must resolve ordinary repos. Every
/// fresh in-memory repo reports bookmark 0, next pull 1, consistent
/// version 0, nil identities and gap, all receipt fields None and
/// `installation_state` `Ordinary` (absent fence / receipt / v3 bookmark
/// project to defaults).
#[tokio::test]
async fn status_multi_stream_emits_one_row_per_resolving_stream() {
    let home = ShamirDb::init_memory().await.unwrap();
    home.create_db("app").await.unwrap();
    home.add_repo("app", RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .unwrap();
    home.add_repo("app", RepoConfig::new("main2", BoxRepoFactory::in_memory()))
        .await
        .unwrap();
    let streams = vec![
        ReplStream {
            scope: ReplScope {
                db: "app".into(),
                repo: Some("main".into()),
                table: None,
            },
            direction: ReplDirection::Pull,
            mode: ReplMode::ReadOnly,
        },
        ReplStream {
            scope: ReplScope {
                db: "app".into(),
                repo: Some("main2".into()),
                table: None,
            },
            direction: ReplDirection::Pull,
            mode: ReplMode::ReadOnly,
        },
    ];
    home.install_seed_profile("multi", &streams).await.unwrap();
    let mut batch = Batch::new();
    batch.id(2);
    batch.op("sub", paused_subscription("subm", "peer", "pub", "multi"));
    home.execute("app", &batch.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    let envelope = numeric_status(&home).await;
    let [first, second] = envelope.subscriptions.as_slice() else {
        panic!(
            "one row per resolving stream, got {}",
            envelope.subscriptions.len()
        );
    };
    let SeedStatusRow::Repository(row0) = first else {
        panic!("a resolved repo expands to the repository row variant");
    };
    let SeedStatusRow::Repository(row1) = second else {
        panic!("a resolved repo expands to the repository row variant");
    };
    assert_eq!(row0.repo, "main");
    assert_eq!(row1.repo, "main2");
    assert_eq!(row0.db, "app");
    assert_eq!(row1.db, "app");
    assert_eq!(row0.name, "subm");
    assert_eq!(row1.name, "subm");
    for row in [row0, row1] {
        assert_eq!(row.state, "paused");
        assert_eq!(row.subscription_state, "paused");
        assert_eq!(row.installation_state, SeedInstallationState::Ordinary);
        assert_eq!(row.recorded_identity, None);
        assert_eq!(row.observed_identity, None);
        assert_eq!(row.upstream_bookmark, Some(0));
        assert_eq!(row.next_pull_version, Some(1));
        assert_eq!(row.local_consistent_version, Some(0));
        assert_eq!(row.certified_gap_first, None);
        assert_eq!(row.certified_gap_through, None);
        for (label, value) in [
            ("artifact_digest", &row.artifact_digest),
            ("source_db", &row.source_db),
            ("source_repo", &row.source_repo),
            ("schema_digest", &row.schema_digest),
        ] {
            assert_eq!(value.as_ref(), None, "{label} present nil");
        }
        assert_eq!(row.source_lineage_id, None, "source_lineage_id present nil");
        for (label, value) in [
            ("source_history_epoch", row.source_history_epoch),
            ("seed_source_version", row.seed_source_version),
            ("local_baseline_version", row.local_baseline_version),
        ] {
            assert_eq!(value, None, "{label} present nil");
        }
    }
}

#[tokio::test]
async fn status_bookmark_overflow_pins_big_decimal_and_nil_next() {
    let home = home(true).await;
    create(&home).await;
    let repo = home.get_db("app").unwrap().get_repo("main").unwrap();
    let info = repo.tx_info_store().await.unwrap();
    save_bookmark_v3(
        &info,
        &BookmarkV3 {
            fence: None,
            bookmark: u64::MAX,
            clean_through: None,
            outstanding_receipt: None,
        },
    )
    .await
    .unwrap();
    let leaves = status_leaves(&repo).await;
    // The bookmark leaf reads back above `i64::MAX`, in the Big domain.
    assert!(
        matches!(leaves[2], QueryValue::Big(_)),
        "u64::MAX must read back as a Big leaf, got {:?}",
        leaves[2]
    );
    let envelope = numeric_status(&home).await;
    let SeedStatusRow::Repository(typed) = &envelope.subscriptions[0] else {
        panic!("repository row variant");
    };
    // Two levels, both pinned on the typed row: the exact u64::MAX value
    // and `next_pull_version` collapsing to nil (checked-add overflow).
    assert_eq!(typed.upstream_bookmark, Some(u64::MAX));
    assert_eq!(typed.next_pull_version, None);
}

// ── S8 producer side: the NUMERIC (reply-record ID 8) status arm. Every
// ── expected byte string below is the shared vector
// ── `typed-reply-seed-status-empty-envelope` or a reader-side round trip.

/// Run one builder op through the network-shaped dispatch path and return the
/// single result record.
async fn admin_record(
    home: &ShamirDb,
    alias: &str,
    op: BatchOp,
) -> Result<QueryRecord, crate::query::batch::BatchError> {
    let mut batch = Batch::new();
    batch.op(alias, op);
    let response = home
        .execute_with_admin_options(
            Actor::System,
            "app",
            &batch.try_build().expect("batch request encoding"),
            AdminExecOptions {
                policy: ExecPolicy::EMBEDDED,
                repo_admin_observer: None,
                cancel: None,
            },
        )
        .await?;
    let result = response
        .results
        .get(&OpSlot(0))
        .unwrap_or_else(|| panic!("batch lost alias {alias}"));
    let [record] = result.records.as_slice() else {
        panic!("expected exactly one record for alias {alias}");
    };
    Ok(record.clone())
}

/// Decode the typed ID 8 slot record of a numeric status request.
async fn numeric_status(home: &ShamirDb) -> SeedSubscriptionLiveStatus {
    let record = admin_record(home, "status", replication_status())
        .await
        .expect("numeric status executes");
    let QueryRecord::TypedReply(reply) = record else {
        panic!("the numeric status arm must emit the typed reply-record ID 8");
    };
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = reply.as_ref() else {
        panic!("the typed reply record must carry the seed-status envelope");
    };
    envelope.clone()
}

/// The NUMERIC arm emits the typed slot record: the empty envelope
/// re-encodes to exactly the pinned shared vector bytes and round-trips
/// through the reader's strict decoder; `list_subscriptions` under the
/// same codec now carries ITS OWN typed id-11 receipt (the slot is
/// status-only).
#[tokio::test]
async fn numeric_status_emits_typed_id8_and_delegates_other_ops() {
    let home = home(false).await;
    let envelope = numeric_status(&home).await;
    assert!(
        envelope.subscriptions.is_empty(),
        "empty catalogue is legitimate"
    );
    let dto = TypedReplyDto::SeedRepositoryStatusLive(envelope.clone());
    let bytes = wire_encode(&dto).expect("wire encode");
    assert_eq!(
        to_hex(&bytes),
        "8108810090",
        "empty ID 8 envelope (shared vector typed-reply-seed-status-empty-envelope)"
    );
    let decoded: TypedReplyDto = wire_decode(&bytes).expect("strict reader decode");
    assert_eq!(decoded, dto, "producer bytes decode through the reader");
    let list = admin_record(&home, "list", list_subscriptions())
        .await
        .expect("numeric list executes");
    let subscriptions = &list_subscriptions_receipt(&list).subscriptions;
    assert!(
        subscriptions.is_empty(),
        "empty catalogue is legitimate, got {subscriptions:?}"
    );
}

/// Producer → reader agreement: the NUMERIC row equals the expected typed
/// row built from the fixed test receipt, leaf for leaf (the complete seed
/// writes no fence, so both identities are absent).
#[tokio::test]
async fn numeric_rows_equal_the_named_rows_reader_decode() {
    let home = home(true).await;
    create(&home).await;
    let envelope = numeric_status(&home).await;
    let [row] = envelope.subscriptions.as_slice() else {
        panic!("one status row");
    };
    let SeedStatusRow::Repository(typed) = row else {
        panic!("a resolved repo expands to the repository row variant");
    };
    let expected_receipt = receipt();
    let expected = SeedRepositoryLiveStatus {
        db: "app".into(),
        repo: "main".into(),
        name: "sub".into(),
        state: "paused".into(),
        subscription_state: "paused".into(),
        status_message: None,
        last_terminal_reason: None,
        // The complete seed writes no fence (it stays absent until identity
        // adoption), so both identities project as absent while the receipt
        // still carries the source identity.
        recorded_identity: None,
        observed_identity: None,
        upstream_bookmark: Some(10),
        next_pull_version: Some(11),
        local_consistent_version: Some(1),
        // `SeedImageWriter::finish` records the recovery gap (1, 1) and the
        // clean horizon, so the persisted certified gap is (1, 1).
        certified_gap_first: Some(1),
        certified_gap_through: Some(1),
        artifact_digest: Some(expected_receipt.artifact_digest.clone()),
        source_db: Some(expected_receipt.source_db.clone()),
        source_repo: Some(expected_receipt.source_repo.clone()),
        source_lineage_id: Some(expected_receipt.source_identity.lineage_id),
        source_history_epoch: Some(expected_receipt.source_identity.history_epoch),
        seed_source_version: Some(expected_receipt.source_version),
        local_baseline_version: Some(expected_receipt.local_baseline),
        schema_digest: Some(expected_receipt.schema_digest.clone()),
        installation_state: SeedInstallationState::Complete,
    };
    assert_eq!(
        **typed, expected,
        "the numeric row equals the fixed receipt"
    );
    assert_eq!(typed.seed_source_version, Some(10), "fixed receipt");
    assert_eq!(typed.local_baseline_version, Some(1), "fixed receipt");
    assert_eq!(typed.installation_state, SeedInstallationState::Complete);
}

/// The overflow window on the NUMERIC side: `u64::MAX` rides the typed row
/// EXACTLY (never the named decimal string) and `next_pull_version`
/// collapses to nil (checked-add overflow).
#[tokio::test]
async fn numeric_status_keeps_u64_max_bookmark_exact() {
    let home = home(true).await;
    create(&home).await;
    let repo = home.get_db("app").unwrap().get_repo("main").unwrap();
    let info = repo.tx_info_store().await.unwrap();
    save_bookmark_v3(
        &info,
        &BookmarkV3 {
            fence: None,
            bookmark: u64::MAX,
            clean_through: None,
            outstanding_receipt: None,
        },
    )
    .await
    .unwrap();
    let envelope = numeric_status(&home).await;
    let SeedStatusRow::Repository(typed) = &envelope.subscriptions[0] else {
        panic!("repository row variant");
    };
    assert_eq!(typed.upstream_bookmark, Some(u64::MAX));
    assert_eq!(typed.next_pull_version, None);
}

/// The catalogue fallback on the numeric side: a MODELLABLE record is the
/// catalogue variant carrying the original record unchanged, and an
/// UNMODELLED key (the fallback's `operator_note`) is an EXPLICIT numeric
/// refusal — a named protocol map is never hidden in the numeric variant,
/// and the NAMED status still refuses the map-bearing reply field.
#[tokio::test]
async fn numeric_fallback_classifies_rows_and_refuses_unmodelled_records() {
    let make_record = |extra_note: bool| {
        let mut fields = crate::types::common::new_map();
        fields.insert("name".into(), QueryValue::Str("sub2".into()));
        fields.insert("upstream".into(), QueryValue::Str("peer".into()));
        fields.insert("publication".into(), QueryValue::Str("pub".into()));
        fields.insert("profile".into(), QueryValue::Str("missing".into()));
        fields.insert("status_message".into(), QueryValue::Null);
        fields.insert("binding_version".into(), QueryValue::Int(1));
        fields.insert("binding_generation".into(), QueryValue::Int(1));
        let mut destination = crate::types::common::new_map();
        destination.insert("db".into(), QueryValue::Str("app".into()));
        destination.insert("repo".into(), QueryValue::Str("main".into()));
        fields.insert(
            "binding_destinations".into(),
            QueryValue::List(vec![QueryValue::Map(destination)]),
        );
        fields.insert("state".into(), QueryValue::Str("paused".into()));
        if extra_note {
            fields.insert("operator_note".into(), QueryValue::Str("watch".into()));
        }
        QueryValue::Map(fields)
    };

    // Modelled record: the catalogue variant, fields intact, round trip.
    let home = home(false).await;
    super::super::catalogue::persist(&home, make_record(false))
        .await
        .unwrap();
    let envelope = numeric_status(&home).await;
    let SeedStatusRow::Catalogue(fallback) = &envelope.subscriptions[0] else {
        panic!("a fallback row keeps the catalogue variant");
    };
    assert_eq!(fallback.fields(), &make_record(false), "fields intact");

    // Unmodelled record: an explicit refusal on both entries.
    let home = self::home(false).await;
    super::super::catalogue::persist(&home, make_record(true))
        .await
        .unwrap();
    let error = admin_record(&home, "status", replication_status())
        .await
        .expect_err("an unmodelled catalogue record is refused in the numeric form");
    assert!(
        error
            .to_string()
            .contains("not representable in the numeric form"),
        "the refusal names the numeric projection, got: {error}"
    );
    let named_error = home
        .execute("app", &{
            let mut batch = Batch::new();
            batch.id(9);
            batch.op("status", replication_status());
            batch.try_build().expect("batch request encoding")
        })
        .await
        .unwrap_err();
    assert!(
        named_error
            .to_string()
            .contains("not representable in the numeric form"),
        "the embedded entry serves the same typed id-8 projection and refuses the unmodelled record, got: {named_error}"
    );
}

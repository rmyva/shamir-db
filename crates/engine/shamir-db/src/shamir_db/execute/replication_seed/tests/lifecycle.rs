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
    ReplDirection, ReplMode, ReplScope, ReplStream, SeedRepositoryLiveStatus, SeedStatusRow,
    SeedSubscriptionLiveStatus, SubAction,
};
use shamir_query_types::batch::{BatchOp, ExecPolicy};
use shamir_query_types::read::query_record::QueryRecord;
use shamir_query_types::read::{OpSlot, TypedReplyDto};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::repl::ReplResponse;
use shamir_types::types::value::QueryValue;

use super::super::catalogue::rows;
use super::validation::{hello, receipt, MetadataCase};
use crate::access::Actor;
use crate::{AdminExecOptions, AdminReplyCodec, ResumeProbe, SeedRefusal, ShamirDb};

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
    home.execute(
        "app",
        &batch
            .to_request_via_msgpack()
            .expect("batch request encoding"),
    )
    .await
    .unwrap();
    home
}

async fn create(home: &ShamirDb) {
    let mut batch = Batch::new();
    batch.id(2);
    batch.op("sub", paused_subscription("sub", "peer", "pub", "prof"));
    home.execute(
        "app",
        &batch
            .to_request_via_msgpack()
            .expect("batch request encoding"),
    )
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
    let status = home.seed_status_entries(vec![before]).await.unwrap();
    assert_eq!(status[0]["upstream_bookmark"].as_i64(), Some(10));
    assert_eq!(status[0]["next_pull_version"].as_i64(), Some(11));
    assert_eq!(status[0]["local_baseline_version"].as_i64(), Some(1));
    assert_eq!(status[0]["local_consistent_version"].as_i64(), Some(1));
    assert_eq!(status[0]["subscription_state"].as_str(), Some("paused"));
    let executor = crate::shamir_db::execute::admin_dispatch::ShamirAdminExecutor {
        shamir: home.clone(),
        db_name: "app".into(),
        actor: crate::access::Actor::System,
        repo_admin_observer: None,
    };
    executor
        .handle_drop_subscription(&shamir_query_types::admin::DropSubscriptionOp {
            drop_subscription: "sub".into(),
            hmac: None,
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

// ── Replication status named capture (#2072/#2073) ────────────────────
//
// The named bytes of `replication_status` are frozen here as LITERALS with
// provenance, never re-derived by a new serializer: the producer under test
// is the real dispatch path (`handle_replication_status` →
// `seed_status_entries`, `execute/admin_db/admin_replication.rs` and
// `execute/replication_seed/status.rs`), driven through the query builder
// op `ddl::replication_status()`, and each byte oracle compares the
// production `QueryValue` named encoding of the returned direct record
// (`rmp_serde::to_vec_named` — the same encoder the admin wire path applies
// to `records[0]`, `read/core/query_record.rs`) against a frozen hex
// literal. Storage-derived leaves (fence identity, bookmark domain,
// consistent version, certified gap) are NOT frozen: they are spliced from
// INDEPENDENT reads of the same repository state, encoded through the same
// production `to_qv` helper the producer itself uses, so the oracle stays
// byte-exact without depending on random lineage ids or unstable storage
// values. Any structural drift in the producer breaks the literals.

/// Frozen named-MessagePack prefix of every `replication_status` /
/// `list_subscriptions` result record: fixmap 0x81, fixstr key
/// "subscriptions" (0xad + 13 ASCII bytes), then the array marker.
/// Provenance: `admin_result(mpack!({"subscriptions": ...}))` (admin
/// dispatch) re-encoded by the production `QueryValue` named serializer;
/// the empty-catalogue form ends in `90` (empty array).
const STATUS_ENVELOPE_HEX: &str = "81ad737562736372697074696f6e73";

/// The CI-observed producer bytes for the head fields (fork PR 331, the
/// input of `status_named_bytes_repository_row_side_by_side_with_list`):
/// the 23-entry map16 header, then the `db`/`repo`/`name` KEY headers —
/// the caller appends the `name` VALUE.
const REPO_ROW_HEAD_HEX: &str = "de0017a26462a3617070a47265706fa46d61696ea46e616d65";

/// The CI-observed producer bytes from `state` through
/// `last_terminal_reason` (same input): the paused row keeps present-nil
/// `status_message` and `last_terminal_reason`.
const REPO_ROW_STATES_HEX: &str = "a57374617465a6706175736564b2737562736372697074696f6e5f7374617465a6706175736564ae7374617475735f6d657373616765c0b46c6173745f7465726d696e616c5f726561736f6ec0";

/// The CI-observed producer bytes of the two identity KEY headers
/// (`b1` fixstr "recorded_identity" / "observed_identity"); the VALUES
/// stay spliced from independent reads.
const IDENTITY_KEYS_HEX: &str =
    "b17265636f726465645f6964656e74697479b16f627365727665645f6964656e74697479";

/// The CI-observed producer bytes of the version-domain KEY headers,
/// one per field (fork PR 331, same input): the fixstr headers only —
/// each value stays spliced from independent reads, interleaved
/// key-then-value exactly as the producer writes them.
const BOOKMARK_KEY_HEX: &str = "b1757073747265616d5f626f6f6b6d61726b";
const NEXT_KEY_HEX: &str = "b16e6578745f70756c6c5f76657273696f6e";
const CONSISTENT_KEY_HEX: &str = "b86c6f63616c5f636f6e73697374656e745f76657273696f6e";
const GAP_FIRST_KEY_HEX: &str = "b36365727469666965645f6761705f6669727374";
const GAP_THROUGH_KEY_HEX: &str = "b56365727469666965645f6761705f7468726f756768";

/// The CI-observed producer bytes of the receipt-bearing tail (fork PR
/// 331, same input): status.rs:85–141 for
/// a COMPLETE seed install with the fixed test receipt of
/// [`super::validation::receipt`]): `artifact_digest` "a"×64 (`d940` str8 +
/// 64 ASCII 'a'), source db/repo, the 16-byte lineage array `dc0010` +
/// sixteen `01` bytes, history epoch 2, source version 10, local baseline
/// 1, `schema_digest` "b"×64, `installation_state` "complete".
const COMPLETE_RECEIPT_TAIL_HEX: &str = concat!(
    "af61727469666163745f646967657374",
    "d940",
    "6161616161616161616161616161616161616161616161616161616161616161",
    "6161616161616161616161616161616161616161616161616161616161616161",
    "a9736f757263655f6462a3617070",       // "source_db": "app"
    "ab736f757263655f7265706fa46d61696e", // "source_repo": "main"
    "b1736f757263655f6c696e656167655f6964dc0010",
    "01010101010101010101010101010101", // lineage [1;16]
    "b4736f757263655f686973746f72795f65706f636802", // epoch 2
    "b3736565645f736f757263655f76657273696f6e0a", // source_version 10
    "b66c6f63616c5f626173656c696e655f76657273696f6e01", // baseline 1
    "ad736368656d615f646967657374",
    "d940",
    "6262626262626262626262626262626262626262626262626262626262626262",
    "6262626262626262626262626262626262626262626262626262626262626262",
    "b2696e7374616c6c6174696f6e5f7374617465a8636f6d706c657465", // "complete"
);

/// The CI-observed producer bytes for the controlled fallback record of
/// `status_fallback_freezes_read_back_record_bytes` (fork PR 331), minus
/// the envelope/list prefix: fixmap `8a` (ten entries), then the record
/// exactly as read back — key order, present-nil `status_message`, absent
/// `last_terminal_reason`, binding destinations and the extra
/// `operator_note` field all retained verbatim.
const FALLBACK_ROW_HEX: &str = concat!(
    "8a",
    "a46e616d65a473756232",                     // "name": "sub2"
    "a8757073747265616da470656572",             // "upstream": "peer"
    "ab7075626c69636174696f6ea3707562",         // "publication": "pub"
    "a770726f66696c65a76d697373696e67",         // "profile": "missing"
    "ae7374617475735f6d657373616765c0",         // "status_message": nil
    "af62696e64696e675f76657273696f6e01",       // "binding_version": 1
    "b262696e64696e675f67656e65726174696f6e01", // "binding_generation": 1
    "b462696e64696e675f64657374696e6174696f6e7391",
    "82a26462a3617070a47265706fa46d61696e", // {"db":"app","repo":"main"}
    "a57374617465a6706175736564",           // "state": "paused"
    "ad6f70657261746f725f6e6f7465a57761746368", // "operator_note": "watch"
);

/// `upstream_bookmark` window of the overflow oracle: fixstr key + the
/// bookmark encoded in the Big domain — a 20-character DECIMAL MessagePack
/// string (`b4` + "18446744073709551615"), never `cf` or a float —
/// followed by `next_pull_version` nil (u64::MAX + 1 overflows). This
/// pins the named byte rule of `to_qv` + `QueryValue::Big` at
/// `status.rs:58–68` independent of the spliced leaves.
const OVERFLOW_BOOKMARK_WINDOW_HEX: &str = concat!(
    "b1757073747265616d5f626f6f6b6d61726b",
    "b43138343436373434303733373039353531363135",
    "b16e6578745f70756c6c5f76657273696f6ec0",
);

/// Lowercase hex of `bytes`.
fn to_hex(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        hex.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
    }
    hex
}

/// Production named-MessagePack bytes of a produced value: the exact
/// serialization the admin wire path applies to a `Direct` record.
fn named_hex(value: &QueryValue) -> String {
    to_hex(&rmp_serde::to_vec_named(value).expect("named msgpack encode"))
}

/// The single direct record of a one-alias builder batch against the
/// routing database, cloned out of the real `BatchResponse`.
async fn builder_result_value(home: &ShamirDb, alias: &str, op: BatchOp) -> QueryValue {
    let mut batch = Batch::new();
    batch.op(alias, op);
    let response = home
        .execute(
            "app",
            &batch
                .to_request_via_msgpack()
                .expect("batch request encoding"),
        )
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
    match record {
        shamir_query_types::read::query_record::QueryRecord::Direct(value) => value.clone(),
        _ => panic!("expected a direct record for alias {alias}"),
    }
}

/// The `subscriptions` list of a status/list result record.
fn subscription_entries(root: &QueryValue) -> Vec<QueryValue> {
    let QueryValue::Map(fields) = root else {
        panic!("status root must be a map");
    };
    let QueryValue::List(entries) = fields.get("subscriptions").expect("subscriptions list") else {
        panic!("subscriptions must be a list");
    };
    entries.clone()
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

/// Full byte oracle of ONE repository row for the given spliced leaves and
/// frozen receipt tail: row head + `name` value + states + the two
/// identity keys each followed by its spliced value + the five
/// version-domain keys each followed by its spliced value + the receipt
/// tail. The caller wraps it with the frozen envelope and the list
/// marker (`format!("{STATUS_ENVELOPE_HEX}91{row}")`).
fn repository_row_hex(name_value_hex: &str, leaves: &[QueryValue], tail_hex: &str) -> String {
    let mut hex = String::from(REPO_ROW_HEAD_HEX);
    hex.push_str(name_value_hex);
    hex.push_str(REPO_ROW_STATES_HEX);
    for (key, leaf) in [
        (&IDENTITY_KEYS_HEX[..36], &leaves[0]),
        (&IDENTITY_KEYS_HEX[36..], &leaves[1]),
        (BOOKMARK_KEY_HEX, &leaves[2]),
        (NEXT_KEY_HEX, &leaves[3]),
        (CONSISTENT_KEY_HEX, &leaves[4]),
        (GAP_FIRST_KEY_HEX, &leaves[5]),
        (GAP_THROUGH_KEY_HEX, &leaves[6]),
    ] {
        hex.push_str(key);
        hex.push_str(&named_hex(leaf));
    }
    hex.push_str(tail_hex);
    hex
}

/// Status named capture, EMPTY catalogue: both the status and the list
/// producer return the same `{ subscriptions: [] }` direct record, whose
/// named bytes are exactly the frozen envelope `81 ad "subscriptions" 90`
/// — one record, `value` unused, one reported returned record even for the
/// empty list (`execute/core/helpers.rs`).
#[tokio::test]
async fn status_named_bytes_empty_match_list_and_freeze_the_envelope() {
    let home = home(false).await;
    let status = builder_result_value(&home, "status", replication_status()).await;
    let list = builder_result_value(&home, "list", list_subscriptions()).await;
    let frozen = format!("{STATUS_ENVELOPE_HEX}90");
    assert_eq!(named_hex(&status), frozen, "status empty-catalogue bytes");
    assert_eq!(named_hex(&list), frozen, "list empty-catalogue bytes");
}

/// Status vs list side by side on a RESOLVED repository row (repository
/// producer branch): status expands the catalogue record into the ordered
/// 23-field row — byte-oracled against the frozen head/tail literals plus
/// the independently-read identity/version leaves — while
/// `list_subscriptions` returns the ORIGINAL record unexpanded, byte-equal
/// to the catalogue read-back. Both branch on the same outer key.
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
    let status = builder_result_value(&home, "status", replication_status()).await;
    let entries = subscription_entries(&status);
    assert_eq!(entries.len(), 1, "one stream with a concrete repo");
    let expected = repository_row_hex("a3737562", &leaves, COMPLETE_RECEIPT_TAIL_HEX);
    assert_eq!(named_hex(&entries[0]), expected, "repository row bytes");
    let list = builder_result_value(&home, "list", list_subscriptions()).await;
    let list_entries = subscription_entries(&list);
    assert_eq!(list_entries.len(), 1, "list returns the original record");
    let original = rows(&home, "subscriptions").await.unwrap().remove(0);
    assert_eq!(named_hex(&list_entries[0]), named_hex(&original));
    assert_ne!(
        named_hex(&entries[0]),
        named_hex(&list_entries[0]),
        "status expanded, list did not"
    );
    assert_eq!(entries[0]["name"].as_str(), Some("sub"));
    assert_eq!(list_entries[0]["name"].as_str(), Some("sub"));
}

/// FALLBACK branch (missing profile): the producer cannot resolve any
/// stream and returns the catalogue record UNCHANGED — the full outer
/// bytes are frozen for this exact input, proving retained order, the
/// present-nil `status_message`, the ABSENT `last_terminal_reason`, the
/// extra `operator_note` field and the binding destinations; the list
/// producer returns byte-identical output for the same row.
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
    super::super::catalogue::persist(&home, record)
        .await
        .unwrap();
    let status = builder_result_value(&home, "status", replication_status()).await;
    let list = builder_result_value(&home, "list", list_subscriptions()).await;
    let frozen = FALLBACK_ROW_HEX;
    let envelope = format!("{STATUS_ENVELOPE_HEX}91{frozen}");
    assert_eq!(named_hex(&status), envelope, "fallback row bytes");
    assert_eq!(named_hex(&list), envelope, "fallback row bytes in list");
    let entries = subscription_entries(&status);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].get("status_message"),
        Some(&QueryValue::Null),
        "present nil is retained verbatim"
    );
    assert_eq!(
        entries[0].get("last_terminal_reason"),
        None,
        "absent stays absent (never synthesized nil)"
    );
}

/// Multi-stream profile: one row PER resolving stream, in profile stream
/// order, with the same subscription name on both rows. The home is fresh
/// and UNSEEDED on purpose: `bind_seed_creation` refuses a multi-stream
/// profile over a repo that already carries a seed receipt
/// (`matches_scope` demands exactly one stream — CI fork PR 331 observed
/// `seed_wrong_scope`), so both streams must resolve ordinary repos. The
/// byte oracle waits for CI evidence (rule: literals only from decoded
/// actual bytes); the leaves are pinned exactly instead — every fresh
/// in-memory repo reports bookmark 0, next pull 1, consistent version 0,
/// nil identities and gap, all eight receipt keys present nil and
/// `installation_state` "ordinary" (`status.rs:28–96`, absent fence /
/// receipt / v3 bookmark project to defaults).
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
    home.execute(
        "app",
        &batch
            .to_request_via_msgpack()
            .expect("batch request encoding"),
    )
    .await
    .unwrap();
    let status = builder_result_value(&home, "status", replication_status()).await;
    let entries = subscription_entries(&status);
    assert_eq!(entries.len(), 2, "one row per resolving stream");
    assert_eq!(entries[0]["repo"].as_str(), Some("main"));
    assert_eq!(entries[1]["repo"].as_str(), Some("main2"));
    assert_eq!(entries[0]["db"].as_str(), Some("app"));
    assert_eq!(entries[1]["db"].as_str(), Some("app"));
    assert_eq!(entries[0]["name"].as_str(), Some("subm"));
    assert_eq!(entries[1]["name"].as_str(), Some("subm"));
    for entry in &entries {
        assert_eq!(entry["state"].as_str(), Some("paused"));
        assert_eq!(entry["subscription_state"].as_str(), Some("paused"));
        assert_eq!(entry["installation_state"].as_str(), Some("ordinary"));
        assert_eq!(entry.get("recorded_identity"), Some(&QueryValue::Null));
        assert_eq!(entry.get("observed_identity"), Some(&QueryValue::Null));
        assert_eq!(entry["upstream_bookmark"], QueryValue::Int(0));
        assert_eq!(entry["next_pull_version"], QueryValue::Int(1));
        assert_eq!(entry["local_consistent_version"], QueryValue::Int(0));
        assert_eq!(entry["certified_gap_first"], QueryValue::Null);
        assert_eq!(entry["certified_gap_through"], QueryValue::Null);
        for key in [
            "artifact_digest",
            "source_db",
            "source_repo",
            "source_lineage_id",
            "source_history_epoch",
            "seed_source_version",
            "local_baseline_version",
            "schema_digest",
        ] {
            assert_eq!(entry.get(key), Some(&QueryValue::Null), "{key} present nil");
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
    let status = builder_result_value(&home, "status", replication_status()).await;
    let entries = subscription_entries(&status);
    assert_eq!(entries.len(), 1);
    // Two levels, both pinned: the in-memory value leaf is Big (the
    // decoded unsigned leaf above i64::MAX), and the SERIALIZED leaf is a
    // decimal MessagePack string — asserted by the frozen window below.
    assert!(
        matches!(entries[0]["upstream_bookmark"], QueryValue::Big(_)),
        "u64::MAX must decode to a Big leaf, got {:?}",
        entries[0]["upstream_bookmark"]
    );
    assert_eq!(entries[0]["next_pull_version"], QueryValue::Null);
    let expected = repository_row_hex("a3737562", &leaves, COMPLETE_RECEIPT_TAIL_HEX);
    let actual = named_hex(&entries[0]);
    assert_eq!(actual, expected, "overflow row bytes");
    assert!(
        actual.contains(OVERFLOW_BOOKMARK_WINDOW_HEX),
        "frozen Big-domain bookmark window must appear verbatim"
    );
}

// ── S8 producer side: the NUMERIC (reply-record ID 8) status arm. Every
// ── expected byte string below is the shared vector
// ── `typed-reply-seed-status-empty-envelope` or a reader-side round trip.

/// Run one builder op under the given admin reply codec (the real
/// network-shaped dispatch path) and return the single result record.
async fn codec_record(
    home: &ShamirDb,
    alias: &str,
    op: BatchOp,
    codec: AdminReplyCodec,
) -> Result<QueryRecord, crate::query::batch::BatchError> {
    let mut batch = Batch::new();
    batch.op(alias, op);
    let response = home
        .execute_with_admin_options(
            Actor::System,
            "app",
            &batch
                .to_request_via_msgpack()
                .expect("batch request encoding"),
            AdminExecOptions {
                policy: ExecPolicy::EMBEDDED,
                repo_admin_observer: None,
                cancel: None,
                admin_codec: codec,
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
    let record = codec_record(
        home,
        "status",
        replication_status(),
        AdminReplyCodec::Numeric,
    )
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
/// same codec keeps its NAMED Direct record (the slot is status-only).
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
    let list = codec_record(
        &home,
        "list",
        list_subscriptions(),
        AdminReplyCodec::Numeric,
    )
    .await
    .expect("numeric list executes");
    assert!(
        matches!(list, QueryRecord::Direct(_)),
        "list_subscriptions keeps its named direct record"
    );
}

/// Producer → reader agreement: the NUMERIC row equals the strict NAMED
/// decode of the named Direct record (the slot reader's named decode
/// path), leaf for leaf, identities included.
#[tokio::test]
async fn numeric_rows_equal_the_named_rows_reader_decode() {
    let home = home(true).await;
    create(&home).await;
    let status = builder_result_value(&home, "status", replication_status()).await;
    let entries = subscription_entries(&status);
    assert_eq!(entries.len(), 1, "one stream with a concrete repo");
    let envelope = numeric_status(&home).await;
    let [row] = envelope.subscriptions.as_slice() else {
        panic!("one status row");
    };
    let SeedStatusRow::Repository(typed) = row else {
        panic!("a resolved repo expands to the repository row variant");
    };
    let bytes = rmp_serde::to_vec_named(&entries[0]).expect("named row encode");
    let named_decode: SeedRepositoryLiveStatus = rmp_serde::from_slice(&bytes).expect("decode");
    assert_eq!(
        **typed, named_decode,
        "the numeric row equals the reader's named decode of the named row"
    );
    assert_eq!(typed.seed_source_version, Some(10), "fixed receipt");
    assert_eq!(typed.local_baseline_version, Some(1), "fixed receipt");
    assert_eq!(
        typed.installation_state,
        shamir_query_types::admin::SeedInstallationState::Complete
    );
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
/// `{1: fields}` variant carrying the original record unchanged, and an
/// UNMODELLED key (the frozen named fallback's `operator_note`) is an
/// EXPLICIT refusal — a named protocol map is never hidden in the numeric
/// variant, while the named arm keeps serving the record unchanged.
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

    // Unmodelled record: an explicit numeric refusal; named serves it.
    let home = self::home(false).await;
    super::super::catalogue::persist(&home, make_record(true))
        .await
        .unwrap();
    let error = codec_record(
        &home,
        "status",
        replication_status(),
        AdminReplyCodec::Numeric,
    )
    .await
    .expect_err("an unmodelled catalogue record is refused in the numeric form");
    assert!(
        error
            .to_string()
            .contains("not representable in the numeric form"),
        "the refusal names the numeric projection, got: {error}"
    );
    let named = builder_result_value(&home, "status", replication_status()).await;
    assert_eq!(subscription_entries(&named).len(), 1, "named arm serves it");
}

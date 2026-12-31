use crate::access::Actor;
use crate::query::write::SetOp;
use crate::types::value::QueryValue;
use crate::{validate_seed_hello, AdminExecOptions, SeedRefusal, ShamirDb};
use shamir_engine::meta::repo_identity::RepoIdentity;
use shamir_engine::repo::SeedReceipt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{replication_profile, replication_status};
use shamir_query_types::admin::{CreatePublicationOp, ReplScope};
use shamir_query_types::batch::{BatchError, BatchResponse, ExecPolicy};
#[cfg(unix)]
use shamir_query_types::read::receipts::ListSubscriptionsReceipt;
#[cfg(unix)]
use shamir_query_types::read::QueryRecord;
#[cfg(unix)]
use shamir_query_types::read::TypedReplyDto;
use shamir_query_types::wire::repl::{ReplRepoInfo, ReplResponse};

/// Unwrap the typed id-11 `ListSubscriptionsReceipt` from a reply record:
/// the list family answers with its own typed record (never the status
/// slot), and this helper names both wrong-shape cases exactly the way the
/// inline let-else chains did.
#[cfg(unix)]
pub(super) fn list_subscriptions_receipt(record: &QueryRecord) -> &ListSubscriptionsReceipt {
    let QueryRecord::TypedReply(dto) = record else {
        panic!("the list family emits its own typed id-11 record, got {record:?}");
    };
    match &**dto {
        TypedReplyDto::ListSubscriptions(receipt) => receipt,
        other => panic!("the list record carries the id-11 receipt, got {other:?}"),
    }
}

/// A peer-metadata mutation paired with the refusal it must provoke.
pub(super) type MetadataCase = (fn(&mut ReplRepoInfo), SeedRefusal);

pub(super) fn receipt() -> SeedReceipt {
    SeedReceipt {
        artifact_digest: "a".repeat(64),
        source_db: "app".into(),
        source_repo: "main".into(),
        source_identity: RepoIdentity {
            lineage_id: [1; 16],
            history_epoch: 2,
        },
        schema_digest: "b".repeat(64),
        source_version: 10,
        local_baseline: 1,
    }
}

pub(super) fn hello() -> ReplResponse {
    ReplResponse::Hello {
        leader_epoch: 1,
        repos: vec![ReplRepoInfo {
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
        }],
    }
}

/// Before SEED-4 Resume accepted all these peers without observing Hello.
#[test]
fn resume_metadata_refusals_are_distinct_and_matching_gap_is_not_bypassed() {
    let cases: &[MetadataCase] = &[
        (|r| r.repo_lineage_id = None, SeedRefusal::MissingIdentity),
        (
            |r| r.repo_lineage_id = Some([2; 16]),
            SeedRefusal::WrongIdentity,
        ),
        (
            |r| r.history_epoch = Some(3),
            SeedRefusal::WrongHistoryEpoch,
        ),
        (
            |r| r.schema_digest = Some("c".repeat(64)),
            SeedRefusal::WrongSchema,
        ),
        (|r| r.publications.clear(), SeedRefusal::WrongPublication),
        (
            |r| r.publications[0].scopes[0].table = Some("rows".into()),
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
    for (mutate, expected) in cases {
        let mut response = hello();
        if let ReplResponse::Hello { repos, .. } = &mut response {
            mutate(&mut repos[0]);
        }
        assert_eq!(
            validate_seed_hello(&receipt(), 10, "pub", &response),
            Err(*expected)
        );
    }
    assert_eq!(
        validate_seed_hello(&receipt(), u64::MAX, "pub", &hello()),
        Err(SeedRefusal::BookmarkOverflow)
    );
    assert_eq!(validate_seed_hello(&receipt(), 10, "pub", &hello()), Ok(()));
    assert_eq!(receipt().source_version.checked_add(1), Some(11));
}

/// A stored stream list that cannot be read must not pass as "no profile yet":
/// its name is taken, and by other content. Red before: the resume path called
/// it `seed_wrong_scope`.
#[tokio::test]
async fn an_unreadable_profile_refuses_with_a_cause_of_its_own() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let table = shamir
        .system_store()
        .replication_profiles_table()
        .await
        .unwrap();
    let mut fields = crate::types::common::new_map();
    fields.insert("name".into(), QueryValue::Str("p".into()));
    fields.insert("streams".into(), QueryValue::Str("damaged".into()));
    put_row(
        &shamir,
        &table,
        "replication_profiles",
        "p",
        QueryValue::Map(fields),
    )
    .await;
    let table = shamir.system_store().subscriptions_table().await.unwrap();
    let mut fields = crate::types::common::new_map();
    fields.insert("name".into(), QueryValue::Str("s".into()));
    fields.insert("profile".into(), QueryValue::Str("p".into()));
    put_row(
        &shamir,
        &table,
        "subscriptions",
        "s",
        QueryValue::Map(fields.clone()),
    )
    .await;

    shamir.create_db("testdb").await.unwrap();
    let mut batch = Batch::new();
    batch.id(1);
    batch.op("p", replication_profile("p"));
    let error = shamir
        .execute("testdb", &batch.try_build().unwrap())
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("already_exists"), "{error}");
    assert_eq!(
        shamir.validate_seed_resume(&QueryValue::Map(fields)).await,
        Err(SeedRefusal::Storage)
    );
}

async fn put_row(
    shamir: &ShamirDb,
    table: &crate::engine::table::TableManager,
    catalogue: &str,
    name: &str,
    record: QueryValue,
) {
    let key = crate::shamir_db::system_store::dval_map1(
        shamir.system_store(),
        table,
        "name",
        QueryValue::Str(name.to_owned()),
    )
    .await
    .unwrap();
    let value = crate::shamir_db::system_store::dval_from_qv(shamir.system_store(), table, &record)
        .await
        .unwrap();
    let op = SetOp {
        set: crate::query::TableRef::new(catalogue),
        key,
        value,
    };
    shamir
        .system_store()
        .set_via_implicit_tx(table, &op)
        .await
        .unwrap();
}

/// A quarantined repo refuses the changelog pull whether or not it has any table:
/// the quarantine proof that does not depend on a table read (an absent table
/// refuses as `unknown_table` before the quarantine verdict).
pub(super) async fn assert_changelog_refused(shamir: &ShamirDb, db: &str, repo: &str) {
    let Err(err) = shamir.read_changelog_bounded(db, repo, 1, 10).await else {
        panic!("{db}/{repo}: changelog pull of a quarantined repo must be refused");
    };
    assert_eq!(err.code(), Some("resync_required"), "{db}/{repo}: {err}");
}

/// Before the replacement image the destination has no table: a table read is the
/// absent-table refusal, and the quarantine is proven by the changelog path.
pub(super) async fn assert_absent_quarantined(
    shamir: &ShamirDb,
    read: Result<BatchResponse, BatchError>,
    db: &str,
    repo: &str,
) {
    let err = read.unwrap_err();
    assert_eq!(err.code(), Some("unknown_table"), "{db}/{repo}: {err}");
    assert_changelog_refused(shamir, db, repo).await;
}

/// Lowercase hex of `bytes`.
#[cfg(unix)]
pub(super) fn to_hex(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        hex.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
    }
    hex
}

/// Options for an EMBEDDED admin batch.
pub(super) fn numeric_admin_options() -> AdminExecOptions {
    AdminExecOptions {
        policy: ExecPolicy::EMBEDDED,
        repo_admin_observer: None,
        cancel: None,
    }
}

/// Execute the read-only `ReplicationStatus` batch.
pub(super) async fn numeric_status_response(
    shamir: &ShamirDb,
    database: &str,
    id: u64,
) -> BatchResponse {
    let mut batch = Batch::new();
    batch.id(id);
    batch.op("rs", replication_status());
    shamir
        .execute_with_admin_options(
            Actor::System,
            database,
            &batch.try_build().unwrap(),
            numeric_admin_options(),
        )
        .await
        .unwrap()
}

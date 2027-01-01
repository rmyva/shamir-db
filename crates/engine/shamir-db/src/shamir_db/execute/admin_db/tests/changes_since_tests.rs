//! Regressions for the changes_since recoverability and repo-handle bounds.

use std::sync::Arc;

use shamir_query_builder::batch::Batch;
#[cfg(feature = "fjall")]
use shamir_query_builder::batch::Durability;
use shamir_query_builder::ddl;
use shamir_query_builder::write::{doc, insert};
use shamir_query_types::read::{QueryRecord, TypedReplyDto};

use super::super::admin_retention::{ChangesSincePause, CHANGES_SINCE_PAUSE};
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::ShamirDb;

fn changes_since_batch(cursor: u64) -> crate::query::batch::BatchRequest {
    let mut batch = Batch::new();
    batch.id(1);
    batch.changes_since("changes", ddl::changes_since(cursor));
    batch.try_build().expect("batch encoding")
}

fn changes(
    response: &crate::query::batch::BatchResponse,
) -> &shamir_query_types::admin::ChangesSinceResponse {
    let reply = &response.results[&shamir_query_types::read::OpSlot(0)];
    let [QueryRecord::TypedReply(dto)] = reply.records.as_slice() else {
        panic!("changes_since must return exactly one typed reply");
    };
    let TypedReplyDto::ChangesSinceResponse(reply) = &**dto else {
        panic!("unexpected reply type: {dto:?}");
    };
    reply
}

#[tokio::test]
async fn changes_since_uses_the_same_handle_for_visibility_journal_and_identity_without_scopes() {
    let shamir = ShamirDb::init_memory().await.expect("memory db");
    shamir.create_db("app").await.expect("create db");
    shamir
        .add_repo(
            "app",
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("rows")),
        )
        .await
        .expect("add repo");

    let original = shamir
        .get_db("app")
        .and_then(|db| db.get_repo("main"))
        .expect("original repo");
    let identity = original.repo_identity().await.expect("identity");
    let write_scope =
        crate::shamir_db::dict_scope::field_scope(&shamir, "app", "main", &["marker"]).await;
    let mut write = Batch::new();
    write.id(2);
    write.scopes([write_scope.scope]);
    write
        .try_insert(
            "seed",
            insert("rows").row(doc().set("marker", "old").expect("field")),
            &*write_scope.resolver,
        )
        .expect("build seed insert");
    shamir
        .execute("app", &write.try_build().expect("seed batch"))
        .await
        .expect("seed write");
    let expected_visible = original.visible_through_sample().expect("sampled gate");
    let (events, _) = original
        .read_changelog_for_replication(0, 100)
        .await
        .expect("read original journal");
    let expected_versions = events
        .iter()
        .map(|event| event.event.commit_version)
        .collect::<Vec<_>>();
    assert!(!expected_versions.is_empty());

    let pause = Arc::new(ChangesSincePause::default());
    let request = changes_since_batch(0);
    let read = {
        let shamir = shamir.clone();
        let pause = Arc::clone(&pause);
        tokio::spawn(async move {
            CHANGES_SINCE_PAUSE
                .scope(Arc::clone(&pause), async move {
                    shamir.execute("app", &request).await
                })
                .await
        })
    };
    pause.after_visibility.notified().await;

    assert!(shamir
        .remove_repo("app", "main")
        .await
        .expect("drop original"));
    shamir
        .add_repo(
            "app",
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("rows")),
        )
        .await
        .expect("recreate repo");
    let replacement = shamir
        .get_db("app")
        .and_then(|db| db.get_repo("main"))
        .expect("replacement repo");
    let replacement_identity = replacement
        .repo_identity()
        .await
        .expect("replacement identity");
    assert_ne!(identity.lineage_id, replacement_identity.lineage_id);

    pause.continue_journal.notify_one();
    let response = read.await.expect("request task").expect("changes_since");
    let reply = changes(&response);
    assert_eq!(reply.visible_through, Some(expected_visible));
    assert_eq!(reply.events.len(), expected_versions.len());
    assert!(
        !reply.events.is_empty(),
        "same-handle journal contains the original commit"
    );
    assert_eq!(reply.events[0].repo, "main");
    assert_eq!(reply.events[0].commit_version, expected_versions[0]);
    assert_eq!(
        reply.lineage_id.as_deref(),
        Some(hex_lineage(&identity.lineage_id).as_str())
    );
    assert_eq!(reply.history_epoch, Some(identity.history_epoch));
}

#[cfg(feature = "fjall")]
#[tokio::test]
async fn changes_since_does_not_return_a_buffered_commit_above_recoverability() {
    let dir = tempfile::tempdir().expect("tempdir");
    let shamir = ShamirDb::init(crate::shamir_db::SystemStoreConfig::Fjall(
        dir.path().join("system"),
    ))
    .await
    .expect("open db");
    shamir.create_db("app").await.expect("create db");
    shamir
        .add_repo(
            "app",
            RepoConfig::new("main", BoxRepoFactory::fjall(dir.path().join("repo")))
                .add_table(TableConfig::new("rows")),
        )
        .await
        .expect("add repo");

    let db = shamir.get_db("app").expect("db");
    let repo = db.get_repo("main").expect("repo");
    repo.core()
        .background_drainer_disabled
        .store(true, std::sync::atomic::Ordering::Release);
    let fields =
        crate::shamir_db::dict_scope::field_scope(&shamir, "app", "main", &["marker"]).await;
    let mut write = Batch::new();
    write.id(3);
    write.durability(Durability::Buffered);
    write.scopes([fields.scope]);
    write
        .try_insert(
            "buffered",
            insert("rows").row(doc().set("marker", "not-recoverable").expect("field")),
            &*fields.resolver,
        )
        .expect("build buffered insert");
    shamir
        .execute("app", &write.try_build().expect("write batch"))
        .await
        .expect("buffered write");

    let repo = shamir
        .get_db("app")
        .and_then(|db| db.get_repo("main"))
        .expect("repo");
    let gate = repo.tx_gate().await.expect("gate");
    let target = gate.completion().watermark();
    let journal = repo
        .read_changelog_bounded(1, 100)
        .await
        .expect("ordinary journal read")
        .read;
    assert_eq!(
        journal
            .events
            .iter()
            .map(|event| event.commit_version)
            .collect::<Vec<_>>(),
        vec![target]
    );
    let wal = repo.wal_group().await.expect("wal group");
    assert!(
        target > wal.recoverable_through(),
        "fixture must retain a buffered WAL tail above R"
    );
    let ordinary_journal = repo
        .read_changelog_from(0, 100)
        .await
        .expect("ordinary journal includes the buffered tail");
    assert_eq!(ordinary_journal.events.len(), 1);
    // A buffered event appears in an ordinary journal read, but a failed
    // recoverability sync keeps changes_since at R rather than leaking it.
    wal.arm_fail_next_sync_for_test();
    let response = shamir
        .execute("app", &changes_since_batch(0))
        .await
        .expect("safe changes_since response");
    assert!(changes(&response).events.is_empty());
    // A subsequent changes_since retry serves the buffered tail after the
    // WAL group successfully advances the recoverability prefix.
    let response = shamir
        .execute("app", &changes_since_batch(0))
        .await
        .expect("changes_since after recoverability advances");
    let served = changes(&response)
        .events
        .iter()
        .map(|event| event.commit_version)
        .collect::<Vec<_>>();
    assert_eq!(served, vec![target]);
    assert_eq!(wal.recoverable_through(), target);
}

fn hex_lineage(lineage: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(32);
    for &byte in lineage {
        encoded.push(char::from(HEX[(byte >> 4) as usize]));
        encoded.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    encoded
}

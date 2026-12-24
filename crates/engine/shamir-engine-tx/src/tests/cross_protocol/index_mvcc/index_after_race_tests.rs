//! After two transactions wrote one row, every index names the row by the
//! value it has and by no other.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use futures::StreamExt;
use shamir_query_types::admin::types::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::{IsolationLevel, TxContext};
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::index2::backend::{IndexQuery, IndexResult};
use crate::index2::functional_backend::FunctionalBackend;
use crate::repo::repo_instance::RepoInstance;
use crate::repo::repo_types::BoxRepo;
use crate::table::{TableConfig, TableManager};
use crate::tx::commit::{PostValidatePrePublishHook, TEST_POST_VALIDATE_PRE_PUBLISH_HOOK};
use crate::tx::CommitError;

struct Fixture {
    repo: RepoInstance,
    table: TableManager,
    name: u64,
    note: u64,
}

impl Fixture {
    async fn new() -> Self {
        let repo = RepoInstance::new(
            "test".into(),
            BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
            Vec::new(),
        );
        repo.add_table_for_test(TableConfig::new("t"));
        let table = repo.get_table("t").await.unwrap();
        let name = id_of(&table, "name").await;
        let note = id_of(&table, "note").await;
        Self {
            repo,
            table,
            name,
            note,
        }
    }

    /// The regular, sorted and functional index of `name`.
    async fn create_indexes(&self) {
        self.table.create_index("regular", &["name"]).await.unwrap();
        self.table
            .create_sorted_index("sorted", &["name"])
            .await
            .unwrap();
        self.table
            .create_index_v2(&CreateIndexOp {
                create_index: "functional".into(),
                table: "t".into(),
                fields: vec![IdPath::new(vec![FieldId::new(self.name).unwrap()]).unwrap()],
                unique: false,
                sorted: false,
                repo: "main".into(),
                index_type: Some("functional".into()),
                fts_tokenizer: None,
                fts_language: None,
                functional_op: Some("lower".into()),
                functional_args: None,
                vector_dim: None,
                vector_metric: None,
                vector_quantization: None,
                include: Vec::new(),
                if_not_exists: false,
            })
            .await
            .unwrap();
    }

    fn row(&self, name: &str, note: &str) -> InnerValue {
        let mut row = new_map_wc(2);
        row.insert(InternerKey::new(self.name), InnerValue::Str(name.into()));
        row.insert(InternerKey::new(self.note), InnerValue::Str(note.into()));
        InnerValue::Map(row)
    }

    async fn insert(&self, name: &str) -> RecordId {
        let (mut tx, _snapshot) = self.repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let id = self
            .table
            .insert_tx(&self.row(name, "n"), Some(&mut tx))
            .await
            .unwrap();
        self.repo.commit_tx(tx).await.unwrap();
        id
    }

    /// A transaction that has replaced the row and is not committed yet.
    async fn update(
        &self,
        id: RecordId,
        name: &str,
        note: &str,
    ) -> (TxContext, shamir_tx::SnapshotGuard) {
        let (mut tx, snapshot) = self.repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        self.table
            .update_tx(id, &self.row(name, note), Some(&mut tx))
            .await
            .unwrap();
        (tx, snapshot)
    }

    async fn delete(&self, id: RecordId) -> (TxContext, shamir_tx::SnapshotGuard) {
        let (mut tx, snapshot) = self.repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        assert!(self.table.delete_tx(id, Some(&mut tx)).await.unwrap());
        (tx, snapshot)
    }

    async fn regular(&self, name: &str) -> usize {
        let index = id_of(&self.table, "regular").await;
        self.table
            .index_manager()
            .lookup_by_index(index, &[InnerValue::Str(name.into())])
            .await
            .unwrap()
            .map_or(0, |ids| ids.len())
    }

    async fn functional(&self, name: &str) -> usize {
        let index = id_of(&self.table, "functional").await;
        let backend = self
            .table
            .index2_registry()
            .get_by_name(index)
            .await
            .unwrap();
        let key = FunctionalBackend::hash_value(&InnerValue::Str(name.into())).to_vec();
        let keys = std::iter::once(key).collect();
        match backend.lookup(IndexQuery::Point { keys }).await.unwrap() {
            IndexResult::Set(ids) => ids.len(),
            IndexResult::Ranked(ids) => ids.len(),
        }
    }

    /// Entries of the sorted index, whatever their value.
    async fn sorted_entries(&self) -> usize {
        let index = id_of(&self.table, "sorted").await;
        let mut prefix = vec![0x80];
        prefix.extend_from_slice(&index.to_be_bytes());
        let batches = self
            .table
            .info_store()
            .scan_prefix_stream(prefix.into(), 1000);
        futures::pin_mut!(batches);
        let mut entries = 0;
        while let Some(batch) = batches.next().await {
            entries += batch.unwrap().len();
        }
        entries
    }

    /// The one row is indexed as `name` and under none of `passed`.
    async fn assert_indexed_as(&self, name: &str, passed: &[&str]) {
        assert_eq!(self.regular(name).await, 1, "regular, {name}");
        assert_eq!(self.functional(name).await, 1, "functional, {name}");
        assert_eq!(self.sorted_entries().await, 1, "sorted");
        self.assert_not_indexed_as(passed).await;
    }

    async fn assert_not_indexed_as(&self, passed: &[&str]) {
        for name in passed {
            assert_eq!(self.regular(name).await, 0, "regular, {name}");
            assert_eq!(self.functional(name).await, 0, "functional, {name}");
        }
    }
}

async fn id_of(table: &TableManager, name: &str) -> u64 {
    let interner = table.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
    }
}

#[tokio::test]
async fn an_update_planned_before_another_removes_its_entries() {
    let f = Fixture::new().await;
    f.create_indexes().await;
    let id = f.insert("a").await;
    let (last, _last) = f.update(id, "c", "n").await;
    let (between, _between) = f.update(id, "b", "n").await;
    f.repo.commit_tx(between).await.unwrap();
    f.repo.commit_tx(last).await.unwrap();
    f.assert_indexed_as("c", &["a", "b"]).await;
}

/// The transaction keeps `name`, another one changed it: the old value is back
/// in the row and has to be back in the indexes.
#[tokio::test]
async fn an_update_of_another_field_restores_the_entries_of_its_row() {
    let f = Fixture::new().await;
    f.create_indexes().await;
    let id = f.insert("a").await;
    let (last, _last) = f.update(id, "a", "changed").await;
    let (between, _between) = f.update(id, "b", "n").await;
    f.repo.commit_tx(between).await.unwrap();
    f.repo.commit_tx(last).await.unwrap();
    f.assert_indexed_as("a", &["b"]).await;
}

#[tokio::test]
async fn a_delete_removes_the_entries_of_the_value_the_row_has() {
    let f = Fixture::new().await;
    f.create_indexes().await;
    let id = f.insert("a").await;
    let (delete, _delete) = f.delete(id).await;
    let (between, _between) = f.update(id, "b", "n").await;
    f.repo.commit_tx(between).await.unwrap();
    f.repo.commit_tx(delete).await.unwrap();
    f.assert_not_indexed_as(&["a", "b"]).await;
    assert_eq!(f.sorted_entries().await, 0);
}

#[tokio::test]
async fn a_row_that_comes_back_after_a_delete_is_indexed_whole() {
    let f = Fixture::new().await;
    f.create_indexes().await;
    let id = f.insert("a").await;
    let (update, _update) = f.update(id, "a", "changed").await;
    let (delete, _delete) = f.delete(id).await;
    f.repo.commit_tx(delete).await.unwrap();
    f.assert_not_indexed_as(&["a"]).await;
    f.repo.commit_tx(update).await.unwrap();
    f.assert_indexed_as("a", &[]).await;
}

#[tokio::test]
async fn a_row_that_comes_back_holds_its_unique_value() {
    let f = Fixture::new().await;
    f.table
        .create_unique_index("unique", &["name"])
        .await
        .unwrap();
    let id = f.insert("a").await;
    let (update, _update) = f.update(id, "a", "changed").await;
    let (delete, _delete) = f.delete(id).await;
    f.repo.commit_tx(delete).await.unwrap();
    f.repo.commit_tx(update).await.unwrap();
    let (mut second, _second) = f.repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(
        f.table
            .insert_tx(&f.row("a", "n"), Some(&mut second))
            .await
            .is_err(),
        "the value is taken"
    );
}

#[tokio::test]
async fn a_row_does_not_come_back_over_a_unique_value_taken_meanwhile() {
    let f = Fixture::new().await;
    f.table
        .create_unique_index("unique", &["name"])
        .await
        .unwrap();
    let id = f.insert("a").await;
    let (update, _update) = f.update(id, "a", "changed").await;
    let (delete, _delete) = f.delete(id).await;
    f.repo.commit_tx(delete).await.unwrap();
    f.insert("a").await;
    assert!(matches!(
        f.repo.commit_tx(update).await,
        Err(CommitError::UniqueViolation { .. })
    ));
}

/// The indexes appear between the write and its commit: they were filled with
/// the old value, which the commit has to take out.
#[tokio::test]
async fn an_index_built_between_write_and_commit_loses_the_old_value() {
    let f = Fixture::new().await;
    let id = f.insert("a").await;
    let (update, _update) = f.update(id, "b", "n").await;
    f.create_indexes().await;
    f.repo.commit_tx(update).await.unwrap();
    f.assert_indexed_as("b", &["a"]).await;
}

/// Both commits are under way at once: the second waits for the first and
/// removes the entries the first has written.
#[tokio::test]
async fn two_commits_of_one_row_do_not_overlap() {
    let f = Fixture::new().await;
    f.create_indexes().await;
    let id = f.insert("a").await;
    let (first, _first) = f.update(id, "b", "n").await;
    let (second, _second) = f.update(id, "c", "n").await;

    let pause = Arc::new(PostValidatePrePublishHook {
        reached: AtomicUsize::new(0),
        resume: tokio::sync::Notify::new(),
        armed: AtomicBool::new(true),
    });
    assert!(TEST_POST_VALIDATE_PRE_PUBLISH_HOOK
        .set(Arc::clone(&pause))
        .is_ok());
    let repo = f.repo.clone();
    let first = tokio::spawn(async move { repo.commit_tx(first).await });
    while pause.reached.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    let repo = f.repo.clone();
    let second = tokio::spawn(async move { repo.commit_tx(second).await });
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    assert!(!second.is_finished(), "the row belongs to the first commit");
    pause.resume.notify_one();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    f.assert_indexed_as("c", &["a", "b"]).await;
}

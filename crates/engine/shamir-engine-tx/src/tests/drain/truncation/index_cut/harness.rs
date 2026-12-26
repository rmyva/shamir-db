//! A repository on disk and a power cut: the store keeps what it has, the
//! unsynced WAL tail is gone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use futures::StreamExt;
use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::IsolationLevel;
use shamir_types::codecs::interned::codec::query_value_to_inner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use shamir_wal::WalSink;

use crate::meta::recovery_marker::save_last_committed;
use crate::repo::{BoxRepoFactory, DurabilityPolicy, RepoInstance};
use crate::table::table_manager::TableManager;
use crate::table::TableConfig;

/// One large row seals a segment; the small commits of a cut never fill one.
const SEGMENT_BYTES: u64 = 64 * 1024;

pub(super) struct Fixture {
    pub(super) dir: tempfile::TempDir,
    pub(super) repo: RepoInstance,
}

/// What a cut will leave: the marker and the WAL files of this moment.
pub(super) struct Stall {
    pub(super) kept: u64,
    segments: Vec<(PathBuf, u64)>,
}

/// `filler` has no index: its commits take none of the locks of `t`.
fn configs() -> Vec<TableConfig> {
    vec![TableConfig::new("t"), TableConfig::new("filler")]
}

pub(super) async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let repo = RepoInstance::from_factory_with_test_segment_bytes(
        "cut".into(),
        BoxRepoFactory::fjall_raw(dir.path().join("cut")),
        configs(),
        DurabilityPolicy::default(),
        SEGMENT_BYTES,
    )
    .await
    .unwrap();
    Fixture { dir, repo }
}

fn segments(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir.join("cut.shamirwal"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "wal"))
        .collect()
}

pub(super) async fn drain(repo: &RepoInstance) {
    repo.repo_interner().await.unwrap().persist().await.unwrap();
    repo.drainer().drain_all(&repo.core).await.unwrap();
}

/// Seal the segment of everything committed so far and drain it away.
pub(super) async fn drain_and_truncate(repo: &RepoInstance) {
    insert(repo, "filler", &InnerValue::Str("x".repeat(70 * 1024))).await;
    insert(repo, "filler", &InnerValue::Str("y".into())).await;
    drain(repo).await;
}

pub(super) async fn logged_versions(repo: &RepoInstance) -> Vec<u64> {
    let wal = repo.repo_wal().await.unwrap();
    let entries = wal.recover().await.unwrap();
    entries.iter().map(|entry| entry.commit_version).collect()
}

/// Drain what is committed; from here on no WAL fsync completes.
pub(super) async fn stall(repo: &RepoInstance, dir: &Path) -> Stall {
    drain(repo).await;
    arm(repo, dir).await
}

/// [`stall`] with what is committed fsynced but left in the WAL.
pub(super) async fn stall_undrained(repo: &RepoInstance, dir: &Path) -> Stall {
    repo.repo_interner().await.unwrap().persist().await.unwrap();
    repo.core.sync_wal().await.unwrap();
    arm(repo, dir).await
}

async fn arm(repo: &RepoInstance, dir: &Path) -> Stall {
    let kept = repo.tx_gate().await.unwrap().last_committed();
    let segments = segments(dir)
        .into_iter()
        .map(|path| {
            let len = std::fs::metadata(&path).unwrap().len();
            (path, len)
        })
        .collect();
    WalSink::arm_pause_next_file_sync();
    Stall { kept, segments }
}

/// Needs a commit after `stall`: its fsync is the parked one.
pub(super) async fn power_cut(repo: RepoInstance, dir: &Path, stall: Stall) -> RepoInstance {
    power_cut_to(repo, dir, stall, configs()).await
}

/// [`power_cut`] of a repository whose tables are now `tables`.
pub(super) async fn power_cut_to(
    repo: RepoInstance,
    dir: &Path,
    stall: Stall,
    tables: Vec<TableConfig>,
) -> RepoInstance {
    WalSink::wait_file_sync_paused().await;
    let info = repo.tx_info_store().await.unwrap();
    save_last_committed(&info, stall.kept).await.unwrap();
    drop((info, repo));
    for path in segments(dir) {
        match stall.segments.iter().find(|(known, _)| *known == path) {
            Some((_, len)) => std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(*len)
                .unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
    }
    super::super::truncation_tests::reopen_disk_repo("cut", dir.join("cut"), tables).await
}

pub(super) async fn row(table: &TableManager, fields: &[(&str, &str)]) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    for (name, value) in fields {
        map.insert(name.to_string(), QueryValue::Str(value.to_string()));
    }
    query_value_to_inner(&QueryValue::Map(map), interner).unwrap()
}

/// The insert as one commit, with the reason of a refusal.
pub(super) async fn try_insert(
    repo: &RepoInstance,
    table: &str,
    value: &InnerValue,
) -> DbResult<RecordId> {
    let table = repo.get_table(table).await?;
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await?;
    let rid = table.insert_tx(value, Some(&mut tx)).await?;
    repo.commit_tx(tx)
        .await
        .map_err(|e| DbError::Internal(e.to_string()))?;
    Ok(rid)
}

pub(super) async fn insert(repo: &RepoInstance, table: &str, value: &InnerValue) -> RecordId {
    try_insert(repo, table, value).await.unwrap()
}

pub(super) async fn update(repo: &RepoInstance, rid: RecordId, value: &InnerValue) {
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(table.update_tx(rid, value, Some(&mut tx)).await.unwrap());
    repo.commit_tx(tx).await.unwrap();
}

pub(super) async fn delete(repo: &RepoInstance, rid: RecordId) {
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(table.delete_tx(rid, Some(&mut tx)).await.unwrap());
    repo.commit_tx(tx).await.unwrap();
}

pub(super) async fn index_name(table: &TableManager, name: &str) -> u64 {
    let interner = table.interner().get().await.unwrap();
    interner.touch_ind(name).unwrap().key().id()
}

/// The owner of `value` in the unique index `by_email`.
pub(super) async fn owner(table: &TableManager, value: &str) -> Option<RecordId> {
    let index = index_name(table, "by_email").await;
    table
        .index_manager()
        .lookup_by_unique_index(index, &[InnerValue::Str(value.into())])
        .await
        .unwrap()
}

pub(super) async fn unique_fixture() -> Fixture {
    let fixture = fixture().await;
    let table = fixture.repo.get_table("t").await.unwrap();
    table
        .create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    fixture
}

/// An index2 index over one field; `kind` is `fts`, `functional` or `vector`.
pub(super) async fn index2(table: &TableManager, kind: &str, field: &str) {
    let id = index_name(table, field).await;
    let path = IdPath::new(vec![FieldId::new(id).expect("field id")]).expect("path");
    let vector = kind == "vector";
    let op = CreateIndexOp {
        create_index: format!("{kind}_idx"),
        table: "t".into(),
        fields: vec![path],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some(kind.into()),
        fts_tokenizer: (kind == "fts").then(|| "whitespace".into()),
        fts_language: None,
        functional_op: (kind == "functional").then(|| "lower".into()),
        functional_args: None,
        vector_dim: vector.then_some(3),
        vector_metric: vector.then(|| "cosine".into()),
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };
    table.create_index_v2(&op).await.unwrap();
}

/// Every index entry of the table: its info store without system records and
/// undo records.
pub(super) async fn postings(table: &TableManager) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let mut entries = BTreeMap::new();
    let mut stream = table.info_store().iter_stream(256);
    while let Some(batch) = stream.next().await {
        for (key, value) in batch.unwrap() {
            let key = key.as_slice();
            let system = RecordId::try_from_bytes(key).is_some_and(|id| id.is_system());
            if !system && !key.starts_with(b"__index_undo") {
                entries.insert(key.to_vec(), value.to_vec());
            }
        }
    }
    entries
}

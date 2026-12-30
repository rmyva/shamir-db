//! #2822 — a repository on disk that stops while a direct write stands between
//! its two halves, and the real open after it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use shamir_engine_table::DirectWritePostingsPauseHook;
use shamir_query_types::batch::VisibilityWait;
use shamir_storage::error::DbError;
use shamir_tx::IsolationLevel;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::runtime::{Builder, Runtime};

use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::{TableConfig, TableManager};

const KINDS: [Kind; 3] = [Kind::Insert, Kind::Set, Kind::Delete];

#[derive(Clone, Copy, Debug)]
enum Kind {
    Insert,
    Set,
    Delete,
}

pub(super) fn runtime() -> Runtime {
    Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// The store gives its directory lock back when its workers notice the drop.
pub(super) async fn open(path: &Path, tables: &[&str]) -> RepoInstance {
    let mut last = None;
    for _ in 0..200 {
        match RepoInstance::from_factory(
            "direct_reopen".into(),
            BoxRepoFactory::fjall_raw(path.to_path_buf()),
            tables.iter().copied().map(TableConfig::new).collect(),
        )
        .await
        {
            Ok(repo) => return repo,
            Err(error) => last = Some(error),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the repository did not open again: {last:?}");
}

/// A row whose only field is `name`.
pub(super) async fn named_row(table: &TableManager, name: &str, n: i64) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut row = new_map();
    row.insert(
        interner.touch_ind(name).unwrap().into_key(),
        InnerValue::Int(n),
    );
    InnerValue::Map(row)
}

pub(super) async fn row(table: &TableManager, n: i64) -> InnerValue {
    named_row(table, "n", n).await
}

/// The count agrees with what a scan shows.
pub(super) async fn check_count(table: &TableManager, expected: usize, when: &str) {
    let mut listed = 0;
    let rows = table.list_stream(16);
    futures::pin_mut!(rows);
    while let Some(batch) = rows.next().await {
        listed += batch.unwrap().len();
    }
    assert_eq!(listed, expected, "{when}: listed");
    assert_eq!(table.count().await.unwrap(), expected, "{when}: counted");
}

/// Two settled rows; then `kind` on the first, stopped with the row durable and
/// nothing else of it done. Returns the first row.
async fn run_until_the_stop(path: &Path, kind: Kind) -> (RepoInstance, RecordId) {
    let repo = open(path, &["t"]).await;
    let table = repo.get_table("t").await.unwrap();
    let first = table.insert(&row(&table, 8).await).await.unwrap();
    table.insert(&row(&table, 20).await).await.unwrap();
    table.interner().persist().await.unwrap();
    table.create_sorted_index("by_n", &["n"]).await.unwrap();
    // Stores the visible floor, which a process that lives longer than the
    // pause of the drainer has done.
    repo.drainer().drain_all(&repo.core).await.unwrap();

    let hook = Arc::new(DirectWritePostingsPauseHook::default());
    table.set_direct_write_postings_pause_hook(Some(Arc::clone(&hook)));
    let writer = table.clone();
    let value = row(&table, 9).await;
    // Detached: it is still parked when the runtime goes.
    drop(tokio::spawn(async move {
        match kind {
            Kind::Insert => writer.insert(&value).await.map(drop),
            Kind::Set => writer.set(first, &value).await.map(drop),
            Kind::Delete => writer.delete(first).await.map(drop),
        }
    }));
    hook.wait_until_parked().await;
    table.set_direct_write_postings_pause_hook(None);
    (repo, first)
}

/// What the open finds: the stopped write shows at once, whole, with the index
/// entries of the row before it until `repair()`; and the repository takes
/// writes, so no version blocks the floor. `later` is a row that a transaction
/// committed beside the stopped write.
///
/// Red while the open knew only the versions of its marker and of the WAL: the
/// row was hidden, and the next write got its version and made it appear.
async fn check_after_the_open(path: &Path, kind: Kind, first: RecordId, later: Option<RecordId>) {
    let repo = open(path, &["t"]).await;
    let gate = repo.tx_gate().await.unwrap();
    assert!(!gate.requires_reopen(), "{kind:?}");
    assert!(!gate.writes_fenced(), "{kind:?}");
    let table = repo.get_table("t").await.unwrap();
    let rows = usize::from(later.is_some())
        + match kind {
            Kind::Insert => 3,
            Kind::Set => 2,
            Kind::Delete => 1,
        };
    check_count(&table, rows, &format!("{kind:?} after the open")).await;
    let expected = match kind {
        Kind::Insert => Some(8),
        Kind::Set => Some(9),
        Kind::Delete => None,
    };
    match expected {
        Some(n) => assert_eq!(table.get(first).await.unwrap(), row(&table, n).await),
        None => assert!(matches!(table.get(first).await, Err(DbError::NotFound(_)))),
    }
    if let Some(later) = later {
        assert_eq!(table.get(later).await.unwrap(), row(&table, 30).await);
    }

    table.repair().await.unwrap();
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{kind:?}: {report:?}");
    check_count(&table, rows, &format!("{kind:?} after the repair")).await;

    // Waits until its version is visible.
    let next = tokio::time::timeout(Duration::from_secs(30), async {
        table.insert(&row(&table, 40).await).await
    })
    .await
    .unwrap_or_else(|_| panic!("{kind:?}: the stopped version blocks the floor"))
    .unwrap();
    assert_eq!(table.get(next).await.unwrap(), row(&table, 40).await);
    check_count(&table, rows + 1, &format!("{kind:?} after the next write")).await;
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{kind:?}: {report:?}");
}

/// The same stop, but a transaction has committed above the pending write.
#[test]
fn a_direct_write_stopped_below_a_commit_shows_after_the_open() {
    for kind in KINDS {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("repo");
        let before = runtime();
        let (first, later) = before.block_on(async {
            let (repo, first) = run_until_the_stop(&path, kind).await;
            let table = repo.get_table("t").await.unwrap();
            let value = row(&table, 30).await;
            // Two rows can share a row lock, and the stopped write keeps its own.
            let (tx, _pin, later) = loop {
                let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
                let later = table.insert_tx(&value, Some(&mut tx)).await.unwrap();
                let rows = [first.to_bytes(), later.to_bytes()];
                let locks = table.row_commit_locks();
                if locks.of_rows(rows.iter().map(|row| row.as_ref())).len() == 2 {
                    break (tx, pin, later);
                }
            };
            repo.commit_tx_with_options(tx, VisibilityWait::Bounded { timeout_ms: 0 })
                .await
                .unwrap();
            (first, later)
        });
        drop(before);

        let after = runtime();
        after.block_on(check_after_the_open(&path, kind, first, Some(later)));
        drop(after);
    }
}

/// The stop is the end of the runtime: every task, the parked write included,
/// is dropped where it stands, and nothing of the repository lives on.
#[test]
fn a_direct_write_stopped_between_its_halves_shows_after_the_open() {
    for kind in KINDS {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("repo");
        let before = runtime();
        let first = before.block_on(async { run_until_the_stop(&path, kind).await.1 });
        drop(before);

        let after = runtime();
        after.block_on(check_after_the_open(&path, kind, first, None));
        drop(after);
    }
}

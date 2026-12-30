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

fn runtime() -> Runtime {
    Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// The store gives its directory lock back when its workers notice the drop.
async fn open(path: &Path) -> RepoInstance {
    let mut last = None;
    for _ in 0..200 {
        match RepoInstance::from_factory(
            "direct_reopen".into(),
            BoxRepoFactory::fjall_raw(path.to_path_buf()),
            vec![TableConfig::new("t")],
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

async fn row(table: &TableManager, n: i64) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut row = new_map();
    row.insert(
        interner.touch_ind("n").unwrap().into_key(),
        InnerValue::Int(n),
    );
    InnerValue::Map(row)
}

/// Two settled rows; then `kind` on the first, stopped with the row durable and
/// nothing else of it done. Returns the first row.
async fn run_until_the_stop(path: &Path, kind: Kind) -> (RepoInstance, RecordId) {
    let repo = open(path).await;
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

/// The count agrees with what a scan shows.
async fn check_count(table: &TableManager, expected: usize, when: &str) {
    let mut listed = 0;
    let rows = table.list_stream(16);
    futures::pin_mut!(rows);
    while let Some(batch) = rows.next().await {
        listed += batch.unwrap().len();
    }
    assert_eq!(listed, expected, "{when}: listed");
    assert_eq!(table.count().await.unwrap(), expected, "{when}: counted");
}

/// What the open finds: no read shows the stopped write, no posting is there,
/// and the repository takes writes, so no version blocks the floor.
///
/// The count of an unclean stop is unknown, so the table is counted anew. The
/// durable row stands in the log above the version the open knows. Red while
/// the count read past that version: a stopped insert counted 3 rows, a stopped
/// delete 1.
///
/// Known gap, older than #2822: a direct write leaves no WAL entry, so the open
/// cannot know its version and issues the same number again. The stopped row
/// then appears with the next write, without its postings, until `repair()`.
async fn check_after_the_open(path: &Path, kind: Kind, first: RecordId) {
    let repo = open(path).await;
    let gate = repo.tx_gate().await.unwrap();
    assert!(!gate.requires_reopen(), "{kind:?}");
    assert!(!gate.writes_fenced(), "{kind:?}");
    let table = repo.get_table("t").await.unwrap();
    assert_eq!(
        table.get(first).await.unwrap(),
        row(&table, 8).await,
        "{kind:?}: half a write is visible"
    );
    check_count(&table, 2, &format!("{kind:?} after the open")).await;
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{kind:?}: {report:?}");

    // Waits until its version is visible.
    let next = tokio::time::timeout(Duration::from_secs(30), async {
        table.insert(&row(&table, 30).await).await
    })
    .await
    .unwrap_or_else(|_| panic!("{kind:?}: the stopped version blocks the floor"))
    .unwrap();
    assert_eq!(table.get(next).await.unwrap(), row(&table, 30).await);

    // The stopped write has appeared with it, and the count has followed.
    let shown = shown_with_one_more(kind);
    check_count(&table, shown, &format!("{kind:?} after the next write")).await;

    // Old or new, but a whole row, and the repair brings the index to it.
    match table.get(first).await {
        Ok(value) => assert!(
            value == row(&table, 8).await || value == row(&table, 9).await,
            "{kind:?}: {value:?}"
        ),
        Err(DbError::NotFound(_)) => assert!(matches!(kind, Kind::Delete)),
        Err(error) => panic!("{kind:?}: {error}"),
    }
    table.repair().await.unwrap();
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{kind:?}: {report:?}");
    check_count(&table, shown, &format!("{kind:?} after the repair")).await;
}

/// Rows in the table once the stopped write shows, with one more row.
fn shown_with_one_more(kind: Kind) -> usize {
    match kind {
        Kind::Insert => 4,
        Kind::Set => 3,
        Kind::Delete => 2,
    }
}

/// The same stop, but a transaction has committed above the pending write. Its
/// WAL frame carries the open past the number of the stopped write, which
/// therefore shows at once: whole, with wrong index entries until `repair()`.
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
        after.block_on(async {
            let repo = open(&path).await;
            let table = repo.get_table("t").await.unwrap();
            assert_eq!(table.get(later).await.unwrap(), row(&table, 30).await);
            let shown = shown_with_one_more(kind);
            check_count(&table, shown, &format!("{kind:?} after the open")).await;
            let expected = match kind {
                Kind::Insert => Some(8),
                Kind::Set => Some(9),
                Kind::Delete => None,
            };
            match expected {
                Some(n) => assert_eq!(table.get(first).await.unwrap(), row(&table, n).await),
                None => assert!(matches!(table.get(first).await, Err(DbError::NotFound(_)))),
            }
            table.repair().await.unwrap();
            let report = table.verify().await.unwrap();
            assert!(report.is_healthy(), "{kind:?}: {report:?}");
            check_count(&table, shown, &format!("{kind:?} after the repair")).await;
        });
        drop(after);
    }
}

/// The stop is the end of the runtime: every task, the parked write included,
/// is dropped where it stands, and nothing of the repository lives on.
#[test]
fn a_direct_write_stopped_between_its_halves_is_absent_after_the_open() {
    for kind in KINDS {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("repo");
        let before = runtime();
        let first = before.block_on(async { run_until_the_stop(&path, kind).await.1 });
        drop(before);

        let after = runtime();
        after.block_on(check_after_the_open(&path, kind, first));
        drop(after);
    }
}

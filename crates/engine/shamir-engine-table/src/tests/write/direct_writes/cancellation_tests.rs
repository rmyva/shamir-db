//! #2822 — a caller that goes away does not leave half a direct write.

use std::sync::Arc;
use std::time::Duration;

use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::Store;
use shamir_tx::repo_tx_gate::VisibleOutcome;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use super::support::{LateAnswerStore, ScoreTable};
use crate::TableManager;

const KINDS: [Kind; 4] = [Kind::Insert, Kind::Batch, Kind::Set, Kind::Delete];

#[derive(Clone, Copy, Debug)]
enum Kind {
    Insert,
    Batch,
    Set,
    Delete,
}

impl Kind {
    async fn run(self, table: TableManager, id: RecordId, rows: [InnerValue; 2]) -> DbResult<()> {
        match self {
            Self::Insert => table.insert(&rows[0]).await.map(drop),
            Self::Batch => table.insert_many(&rows).await.map(drop),
            Self::Set => table.set(id, &rows[0]).await.map(drop),
            Self::Delete => table.delete(id).await.map(drop),
        }
    }

    fn versions(self) -> u64 {
        match self {
            Self::Batch => 2,
            _ => 1,
        }
    }
}

/// The caller is cancelled while it waits for the answer of the history log:
/// the row is durable, nothing else of the write exists. The write must end
/// without its caller, with postings and count, and give its guards back.
///
/// Red before the repair: a cancelled insert or batch marked its version
/// aborted, the visible floor passed the durable row and no posting pointed to
/// it; a cancelled set or delete stopped the repository until its reopen.
#[tokio::test]
async fn a_write_cancelled_during_its_append_ends_whole() {
    for kind in KINDS {
        let history = Arc::new(LateAnswerStore::default());
        let scores = ScoreTable::new(Arc::clone(&history) as Arc<dyn Store>).await;
        let table = &scores.table;
        let gate = &scores.gate;
        let id = scores.insert(30).await;
        let floor = gate.visible_floor();

        history.hold_next_answer();
        let rows = [scores.row(45), scores.row(46)];
        let caller = tokio::spawn(kind.run(table.clone(), id, rows));
        history.wait_until_landed().await;
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert_eq!(gate.visible_floor(), floor, "{kind:?}: published too early");

        history.answer.notify_one();
        let outcome = tokio::time::timeout(
            Duration::from_secs(20),
            gate.await_visible(floor + kind.versions()),
        )
        .await
        .unwrap_or_else(|_| panic!("{kind:?}: the write did not end"));
        assert_eq!(outcome, VisibleOutcome::Visible, "{kind:?}");
        assert!(!gate.requires_reopen(), "{kind:?}");

        match kind {
            Kind::Insert | Kind::Batch => {
                let new = scores.posted(45).await;
                assert_eq!(new.len(), 1, "{kind:?}: the row has its posting");
                assert_eq!(table.get(new[0]).await.unwrap(), scores.row(45));
                assert_eq!(scores.posted(30).await, [id]);
            }
            Kind::Set => {
                assert_eq!(table.get(id).await.unwrap(), scores.row(45));
                assert_eq!(scores.posted(45).await, [id]);
                assert!(scores.posted(30).await.is_empty());
            }
            Kind::Delete => {
                assert!(matches!(table.get(id).await, Err(DbError::NotFound(_))));
                assert!(scores.posted(30).await.is_empty());
            }
        }
        if let Kind::Batch = kind {
            assert_eq!(scores.posted(46).await.len(), 1);
        }
        let count = match kind {
            Kind::Insert => 2,
            Kind::Batch => 3,
            Kind::Set => 1,
            Kind::Delete => 0,
        };
        assert_eq!(table.count().await.unwrap(), count, "{kind:?}");

        // Writers and DDL get through: no guard was left behind.
        scores.insert(60).await;
        tokio::time::timeout(
            Duration::from_secs(20),
            table.create_index("again", &["score"]),
        )
        .await
        .unwrap_or_else(|_| panic!("{kind:?}: a writer guard was left behind"))
        .unwrap();
    }
}

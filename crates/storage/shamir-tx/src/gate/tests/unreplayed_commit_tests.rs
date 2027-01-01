//! #2836 — what the gate tells of commits that broke off after their WAL frame.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::poll;
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalOpV2, WalTicket, WalTicketState};

use crate::repo_tx_gate::VisibleOutcome;
use crate::RepoTxGate;

const TABLE: u64 = 9;

fn row(n: u8) -> RecordId {
    RecordId([n; 16])
}

/// A commit that sets row 1 and removes row 2 of [`TABLE`], and sets row 3 of
/// another one; dropped with its frame in `state`.
fn break_off(gate: &RepoTxGate, state: WalTicketState) -> (u64, Arc<WalTicket>) {
    let put = |table_id_interned, rid| WalOpV2::Put {
        table_id_interned,
        rid,
        body: Bytes::from_static(b"value"),
    };
    let remove = WalOpV2::Delete {
        table_id_interned: TABLE,
        rid: row(2),
    };
    let ops = vec![put(TABLE, row(1)), remove, put(TABLE + 1, row(3))];
    let mut commit = gate.assign_next_version_guarded();
    let version = commit.version();
    let entry = WalEntryV2::new(version, 7, ops).with_commit_version(version);
    let ticket = Arc::new(WalTicket::detached_for_test(state));
    commit.wal_queued(Arc::clone(&ticket), Arc::new(entry));
    drop(commit);
    (version, ticket)
}

fn rows_of(version: u64) -> Vec<(u64, RecordId, Option<Bytes>)> {
    vec![
        (version, row(1), Some(Bytes::from_static(b"value"))),
        (version, row(2), None),
    ]
}

/// What the drain does once the rows are applied.
fn replayed(gate: &RepoTxGate, version: u64) {
    gate.complete_orphaned_post_wal(version);
    gate.mark_durable(version);
    gate.forget_orphaned_post_wal(version);
}

#[test]
fn a_written_commit_is_named_until_it_is_applied() {
    let gate = RepoTxGate::fresh();
    gate.assign_next_version_guarded().commit();
    assert_eq!(gate.unreplayed_commit(), None);
    assert_eq!(gate.unreplayed_rows(TABLE), Some(Vec::new()));

    let (version, _ticket) = break_off(&gate, WalTicketState::Written);
    assert_eq!(gate.unreplayed_commit(), Some(version));
    assert_eq!(gate.unreplayed_rows(TABLE), Some(rows_of(version)));

    // Settled is applied, also before the drain forgets the commit.
    gate.complete_orphaned_post_wal(version);
    assert_eq!(gate.unreplayed_commit(), None);
    replayed(&gate, version);
    assert_eq!(gate.unreplayed_rows(TABLE), Some(Vec::new()));
}

/// The frame of a commit can be on its way when the commit breaks off.
#[test]
fn a_commit_in_doubt_is_named_and_its_rows_are_not() {
    let gate = RepoTxGate::fresh();
    let (version, ticket) = break_off(&gate, WalTicketState::Pending);
    assert_eq!(gate.unreplayed_commit(), Some(version));
    assert_eq!(gate.unreplayed_rows(TABLE), None);

    // The gate asks the ticket, so it need not wait for the next drain pass.
    ticket.complete_detached_for_test(WalTicketState::Written);
    assert_eq!(gate.unreplayed_rows(TABLE), Some(rows_of(version)));

    let gate = RepoTxGate::fresh();
    let (version, ticket) = break_off(&gate, WalTicketState::Pending);
    ticket.complete_detached_for_test(WalTicketState::Failed);
    assert_eq!(gate.unreplayed_rows(TABLE), Some(Vec::new()));
    assert!(gate.take_unresolved(version).is_some());
    gate.abort_unwritten(version);
    assert_eq!(gate.unreplayed_commit(), None);
}

fn named_for(gate: &RepoTxGate, table: u64, id: RecordId) -> Option<u64> {
    gate.unreplayed_commit_of(|of, row| of == table && *row == id)
}

/// Whoever takes a row waits for the commits of this row alone.
#[test]
fn a_commit_is_named_for_the_rows_it_writes() {
    for state in [WalTicketState::Written, WalTicketState::Pending] {
        let gate = RepoTxGate::fresh();
        let (first, _ticket) = break_off(&gate, state);
        let (second, _ticket) = break_off(&gate, state);
        for (table, id) in [(TABLE, row(1)), (TABLE, row(2)), (TABLE + 1, row(3))] {
            assert_eq!(
                named_for(&gate, table, id),
                Some(second),
                "{state:?} {id:?}"
            );
        }
        for (table, id) in [(TABLE, row(3)), (TABLE + 1, row(1)), (TABLE + 2, row(1))] {
            assert_eq!(named_for(&gate, table, id), None, "{state:?} {id:?}");
        }
        if state == WalTicketState::Written {
            replayed(&gate, first);
            assert_eq!(named_for(&gate, TABLE, row(1)), Some(second));
            replayed(&gate, second);
            assert_eq!(named_for(&gate, TABLE, row(1)), None);
        }
    }
}

/// The clock stands still but for what the test and the wait itself move.
#[tokio::test(start_paused = true)]
async fn a_long_wait_is_reported_now_and_then() {
    let gate = RepoTxGate::fresh();
    let (version, _ticket) = break_off(&gate, WalTicketState::Written);
    let mut wait = pin!(gate.await_replayed("a test", RepoTxGate::unreplayed_commit));
    for (seconds, reports) in [(4, 0), (2, 1), (50, 1), (15, 2)] {
        let more = tokio::time::timeout(Duration::from_secs(seconds), wait.as_mut()).await;
        assert!(more.is_err(), "nobody has applied it");
        assert_eq!(gate.replay_wait_reports(), reports);
    }
    replayed(&gate, version);
    assert_eq!(wait.await, VisibleOutcome::Visible);
}

#[tokio::test]
async fn the_wait_ends_when_the_last_one_is_applied() {
    let gate = RepoTxGate::fresh();
    let wait = || gate.await_replayed("a test", RepoTxGate::unreplayed_commit);
    assert_eq!(wait().await, VisibleOutcome::Visible);

    let (first, _ticket) = break_off(&gate, WalTicketState::Written);
    let (second, _ticket) = break_off(&gate, WalTicketState::Written);
    let mut waiting = pin!(wait());
    assert!(poll!(waiting.as_mut()).is_pending());
    replayed(&gate, first);
    assert!(poll!(waiting.as_mut()).is_pending());
    replayed(&gate, second);
    assert_eq!(waiting.await, VisibleOutcome::Visible);

    break_off(&gate, WalTicketState::Unknown);
    assert_eq!(wait().await, VisibleOutcome::ReopenRequired);
}

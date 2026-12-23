//! Refused-read audit coalescing regressions (extracted from
//! `cursor_removal_tests.rs`, which previously carried them as an inline
//! `#[cfg(test)]` module).

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::db_handler::repo_audit::{
    enqueue_refused_read_audit, CancelRefusalAudit, CANCEL_AUDIT_PRINCIPAL_SHARE,
};
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::session::{Session, SessionPermissions};
const TIMEOUT: Duration = Duration::from_secs(120);
fn session(name: &str, sid: u8) -> Session {
    let mut session = Session::new(
        [sid; 16],
        name.to_owned(),
        SessionPermissions::new(false, false, Vec::new()),
        TransportKind::Tcp,
        BindingMode::None,
        [0; 32],
        1_000,
    );
    session.session_id = [sid; 32];
    session
}

#[derive(Default)]
struct GatedAppender {
    gate: Mutex<GateState>,
    release: Condvar,
    recorded: Mutex<Vec<AuditEntry>>,
}

#[derive(Default)]
struct GateState {
    entered: usize,
    released: bool,
}

impl GatedAppender {
    /// Unblock every parked `append_entry`, including future calls.
    fn release_all(&self) {
        self.gate.lock().unwrap().released = true;
        self.release.notify_all();
    }

    fn recorded(&self) -> Vec<AuditEntry> {
        self.recorded.lock().unwrap().clone()
    }
}

impl AuditAppender for GatedAppender {
    fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error> {
        // Synchronous by trait: this runs inside the blocking audit job, so
        // the guard never crosses an `.await`.
        let mut gate = self.gate.lock().unwrap();
        gate.entered += 1;
        self.release.notify_all();
        while !gate.released {
            let (next, waited) = self
                .release
                .wait_timeout(gate, TIMEOUT)
                .map_err(|_| std::io::Error::other("gated appender mutex poisoned"))?;
            gate = next;
            if waited.timed_out() && !gate.released {
                return Err(std::io::Error::other("gated appender release timed out"));
            }
        }
        drop(gate);
        self.recorded.lock().unwrap().push(entry.clone());
        Ok(())
    }

    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

#[tokio::test]
async fn refused_read_rollover_emits_carried_repeat_count() {
    // Round 1 suppressed only before queue submission and advanced the window
    // before admission; saturated queue rejection poisoned this key, and
    // rollover rejection discarded repeats. Here rejected first/rollover jobs
    // must leave the first-event window and carried count available.
    let appender = Arc::new(GatedAppender::default());
    appender.release_all();
    let writer = Arc::new(AuditChainWriter::new_with_shared(
        Arc::new(AuditChain::new([31; 32])),
        appender.clone(),
    ));
    let queue = Arc::new(CancelRefusalAudit::default());
    let alice = session("rollover", 12);
    assert_eq!(queue.refused_read_window_for_test(), Duration::from_secs(3));
    let start = Instant::now();
    queue.set_refused_read_clock_for_test(start);
    let first = enqueue_refused_read_audit(
        &queue,
        &writer,
        &alice,
        "get_record",
        ("app", "repo", "table"),
        "denied",
    );
    if let Some(first) = first {
        tokio::time::timeout(TIMEOUT, first)
            .await
            .expect("first rollover append timed out")
            .unwrap();
    }
    let repeat_one = enqueue_refused_read_audit(
        &queue,
        &writer,
        &alice,
        "get_record",
        ("app", "repo", "table"),
        "denied",
    );
    let repeat_two = enqueue_refused_read_audit(
        &queue,
        &writer,
        &alice,
        "get_record",
        ("app", "repo", "table"),
        "denied",
    );
    queue.set_refused_read_clock_for_test(start + queue.refused_read_window_for_test());
    let rollover = enqueue_refused_read_audit(
        &queue,
        &writer,
        &alice,
        "get_record",
        ("app", "repo", "table"),
        "denied",
    );
    let all_admitted = rollover.is_some();
    appender.release_all();
    if let Some(rollover) = rollover {
        tokio::time::timeout(TIMEOUT, rollover)
            .await
            .expect("rollover job timed out")
            .unwrap();
    }
    assert!(repeat_one.is_none() && repeat_two.is_none());
    assert!(
        all_admitted,
        "first and rollover append must both be admitted"
    );
    let recorded = appender.recorded();
    assert_eq!(recorded.len(), 2);
    let details: serde_json::Value =
        rmp_serde::from_slice(&recorded[1].details_canonical_msgpack).expect("rollover details");
    assert_eq!(details["repeated"], 2);
}

#[tokio::test]
async fn refused_read_rejected_first_and_rollover_admission_preserve_state() {
    // Broken round-1 code mutates before bounded queue admission: the first retry
    // would be suppressed, and a rejected rollover would discard its carried count.
    let appender = Arc::new(GatedAppender::default());
    appender.release_all();
    let writer = Arc::new(AuditChainWriter::new_with_shared(
        Arc::new(AuditChain::new([43; 32])),
        appender.clone(),
    ));
    let queue = Arc::new(CancelRefusalAudit::default());
    let user = session("retry", 14);
    let start = Instant::now();
    queue.set_refused_read_clock_for_test(start);

    let mut held = queue.seed_reservations_for_test("full-0", CANCEL_AUDIT_PRINCIPAL_SHARE);
    for index in 1..8 {
        held.append(
            queue
                .seed_reservations_for_test(&format!("full-{index}"), CANCEL_AUDIT_PRINCIPAL_SHARE),
        );
    }
    assert_eq!(
        queue.global_held_for_test(),
        CancelRefusalAudit::global_capacity_for_test()
    );
    let rejected = enqueue_refused_read_audit(
        &queue,
        &writer,
        &user,
        "get_record",
        ("app", "repo", "first"),
        "denied",
    );
    drop(held);
    let first = enqueue_refused_read_audit(
        &queue,
        &writer,
        &user,
        "get_record",
        ("app", "repo", "first"),
        "denied",
    );
    let first_ok = first.is_some();
    if let Some(job) = first {
        tokio::time::timeout(TIMEOUT, job)
            .await
            .expect("first retry timed out")
            .unwrap();
    }
    assert!(rejected.is_none());
    assert!(
        first_ok,
        "queue rejection must not poison the suppression window"
    );

    let initial = enqueue_refused_read_audit(
        &queue,
        &writer,
        &user,
        "get_record",
        ("app", "repo", "rollover"),
        "denied",
    );
    if let Some(job) = initial {
        tokio::time::timeout(TIMEOUT, job)
            .await
            .expect("initial event timed out")
            .unwrap();
    }
    for _ in 0..2 {
        assert!(enqueue_refused_read_audit(
            &queue,
            &writer,
            &user,
            "get_record",
            ("app", "repo", "rollover"),
            "denied"
        )
        .is_none());
    }
    queue.set_refused_read_clock_for_test(start + queue.refused_read_window_for_test());
    let mut held = queue.seed_reservations_for_test("full-0", CANCEL_AUDIT_PRINCIPAL_SHARE);
    for index in 1..8 {
        held.append(
            queue
                .seed_reservations_for_test(&format!("full-{index}"), CANCEL_AUDIT_PRINCIPAL_SHARE),
        );
    }
    let rejected_rollover = enqueue_refused_read_audit(
        &queue,
        &writer,
        &user,
        "get_record",
        ("app", "repo", "rollover"),
        "denied",
    );
    drop(held);
    let rollover = enqueue_refused_read_audit(
        &queue,
        &writer,
        &user,
        "get_record",
        ("app", "repo", "rollover"),
        "denied",
    );
    let rollover_ok = rollover.is_some();
    if let Some(job) = rollover {
        tokio::time::timeout(TIMEOUT, job)
            .await
            .expect("rollover retry timed out")
            .unwrap();
    }
    assert!(rejected_rollover.is_none());
    assert!(
        rollover_ok,
        "rejected rollover must preserve old window and repeat count"
    );
    let details = appender
        .recorded()
        .into_iter()
        .filter_map(|entry| {
            rmp_serde::from_slice::<serde_json::Value>(&entry.details_canonical_msgpack).ok()
        })
        .find(|details| details["table"] == "rollover" && details.get("repeated").is_some())
        .expect("rollover record");
    assert_eq!(details["repeated"], 2);
}

#[tokio::test]
async fn refused_read_key_table_evicts_lru_and_contention_does_not_block() {
    // Round 1 shares a global coalescer mutex, and this worker's bounded receive
    // catches a regression to blocking lock without hanging the test thread.
    // The appender stays released so LRU cardinality is independent of queue share.
    let appender = Arc::new(GatedAppender::default());
    appender.release_all();
    let writer = Arc::new(AuditChainWriter::new_with_shared(
        Arc::new(AuditChain::new([37; 32])),
        appender.clone(),
    ));
    let queue = Arc::new(CancelRefusalAudit::default());
    let alice = session("bounded-coalescer", 13);
    let key_cap = queue.refused_read_key_cap_for_test();
    let start = Instant::now();
    queue.set_refused_read_clock_for_test(start);
    let mut appended = 0;
    for index in 0..key_cap {
        let table = format!("table-{index}");
        let job = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", &table),
            "denied",
        );
        let completed = match job {
            Some(job) => tokio::time::timeout(TIMEOUT, job)
                .await
                .is_ok_and(|result| result.is_ok()),
            None => false,
        };
        appended += usize::from(completed);
        assert!(
            completed,
            "key-table fill append {index} completes before next admission"
        );
    }
    assert_eq!(appended, key_cap);
    assert_eq!(queue.refused_read_key_cap_for_test(), key_cap);
    assert_eq!(queue.refused_read_window_for_test(), Duration::from_secs(3));
    assert_eq!(
        queue.refused_read_key_count_for_test(&alice.username),
        queue.refused_read_key_cap_for_test()
    );
    assert_eq!(queue.refused_read_principal_count_for_test(), 1);

    // The initial insertion touched keys 0..63 in order; fill an additional
    // key to evict the actual LRU key-0, then prove key-1 remains in-window
    // before re-emitting key-0 to prove it was evicted.
    let overflow_job = enqueue_refused_read_audit(
        &queue,
        &writer,
        &alice,
        "get_record",
        ("app", "repo", "table-overflow"),
        "denied",
    );
    let overflow_admitted = overflow_job.is_some();
    let overflow_completed = match overflow_job {
        Some(job) => tokio::time::timeout(TIMEOUT, job)
            .await
            .is_ok_and(|result| result.is_ok()),
        None => false,
    };
    let retained = enqueue_refused_read_audit(
        &queue,
        &writer,
        &alice,
        "get_record",
        ("app", "repo", "table-1"),
        "denied",
    );
    let retained_was_coalesced = retained.is_none();
    let retained_completed = match retained {
        Some(job) => tokio::time::timeout(TIMEOUT, job)
            .await
            .is_ok_and(|result| result.is_ok()),
        None => true,
    };
    let evicted = enqueue_refused_read_audit(
        &queue,
        &writer,
        &alice,
        "get_record",
        ("app", "repo", "table-0"),
        "denied",
    );
    let evicted_admitted = evicted.is_some();
    let evicted_completed = match evicted {
        Some(job) => tokio::time::timeout(TIMEOUT, job)
            .await
            .is_ok_and(|result| result.is_ok()),
        None => false,
    };
    assert!(overflow_admitted && overflow_completed && evicted_admitted && evicted_completed);
    assert!(
        retained_was_coalesced && retained_completed,
        "non-LRU key retains its original window"
    );
    assert_eq!(
        queue.refused_read_key_count_for_test(&alice.username),
        queue.refused_read_key_cap_for_test()
    );
    assert_eq!(queue.refused_read_principal_count_for_test(), 1);
    assert_eq!(
        appender.recorded().len(),
        queue.refused_read_key_cap_for_test() + 2
    );

    // Fill all principal slots. Touch principal-0 again so it is newest;
    // principal-1 is now the LRU and must be the one evicted by principal-256.
    let principal_cap = queue.refused_read_principal_cap_for_test();
    let names_before_overflow = principal_cap - 1; // Alice already owns one slot.
    for index in 0..names_before_overflow {
        let principal = session(&format!("principal-{index}"), (index % 251) as u8);
        let job = enqueue_refused_read_audit(
            &queue,
            &writer,
            &principal,
            "get_record",
            ("app", "repo", "table"),
            "denied",
        );
        let completed = match job {
            Some(job) => tokio::time::timeout(TIMEOUT, job)
                .await
                .is_ok_and(|result| result.is_ok()),
            None => false,
        };
        assert!(
            completed,
            "principal fill append {index} completes before next admission"
        );
    }
    // Touch Alice after the fill so principal-0 is newer and principal-1 is
    // the least-recently-touched principal before the overflow insertion.
    let alice_repeat = enqueue_refused_read_audit(
        &queue,
        &writer,
        &alice,
        "get_record",
        ("app", "repo", "table-1"),
        "denied",
    );
    assert!(alice_repeat.is_none());
    let touched = session("principal-0", 90);
    let touched_repeat = enqueue_refused_read_audit(
        &queue,
        &writer,
        &touched,
        "get_record",
        ("app", "repo", "table"),
        "denied",
    );
    let touched_was_coalesced = touched_repeat.is_none();
    let new_principal = session("principal-overflow", 91);
    let principal_eviction = enqueue_refused_read_audit(
        &queue,
        &writer,
        &new_principal,
        "get_record",
        ("app", "repo", "table"),
        "denied",
    );
    let principal_eviction_admitted = principal_eviction.is_some();
    let principal_eviction_completed = match principal_eviction {
        Some(job) => tokio::time::timeout(TIMEOUT, job)
            .await
            .is_ok_and(|result| result.is_ok()),
        None => false,
    };
    assert!(touched_was_coalesced);
    assert!(principal_eviction_admitted && principal_eviction_completed);
    assert_eq!(queue.refused_read_principal_count_for_test(), principal_cap);
    assert_eq!(
        appender.recorded().len(),
        principal_cap + queue.refused_read_key_cap_for_test() + 2
    );
    assert!(queue.refused_read_principal_contains_for_test("principal-0"));
    assert!(!queue.refused_read_principal_contains_for_test("principal-1"));
    assert!(queue.refused_read_principal_contains_for_test("principal-overflow"));

    queue.lock_refused_read_state_for_test(&alice.username, || {
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(0);
        let worker_queue = Arc::clone(&queue);
        let worker_writer = Arc::clone(&writer);
        let worker_alice = session(&alice.username, 10);
        std::thread::spawn(move || {
            let _ = done_tx.send(
                enqueue_refused_read_audit(
                    &worker_queue,
                    &worker_writer,
                    &worker_alice,
                    "get_record",
                    ("app", "repo", "blocked"),
                    "denied",
                )
                .is_some(),
            );
        });
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(1)).ok(),
            Some(false),
            "same-principal contention must be refused nonblocking while its lock is held"
        );
    });
    let independent = enqueue_refused_read_audit(
        &queue,
        &writer,
        &session("contention-outsider", 15),
        "get_record",
        ("app", "repo", "blocked"),
        "denied",
    );
    assert!(
        independent.is_some(),
        "one principal's lock contention cannot affect another principal"
    );
    if let Some(job) = independent {
        tokio::time::timeout(TIMEOUT, job)
            .await
            .expect("independent job timed out")
            .unwrap();
    }
    assert_eq!(queue.dropped_count(), 1);
    assert_eq!(
        queue.refused_read_principal_count_for_test(),
        principal_cap,
        "contention does not create or evict a principal"
    );
    assert_eq!(
        queue.refused_read_key_count_for_test(&alice.username),
        queue.refused_read_key_cap_for_test()
    );
    assert_eq!(
        appender.recorded().len(),
        principal_cap + queue.refused_read_key_cap_for_test() + 3
    );
    assert!(
        queue.drain().await,
        "coalescer contention path leaves audit queue drained"
    );
}

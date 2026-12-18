//! Brief 194 (task #2133 part A): an acknowledged write must not be lost by
//! a real `SIGKILL` of the server process; each ATTEMPTED (outcome-unknown)
//! transaction must be wholly absent or wholly present, per table pair.
//!
//! Per WAL commit tier (`buffered`, `synced` — the only tiers the write
//! path accepts, `WalCommitTier` in `shamir-query-types`), the test:
//! fresh data dir → deterministic acked writes (each awaited to a COMMITTED
//! transaction ack, exact values recorded) → a genuinely started but
//! UNAWAITED burst of transactional writes (one row into EACH of two
//! tables per transaction) → hard `SIGKILL` → restart on the SAME data
//! directory → verify. The tier is the COMMIT-ack tier (ALTER REPO
//! `durability.wal_commit`, resolved into the group-commit write vs fsync
//! seam); the request-level `RequestDurability::Synced` post-commit flush
//! is deliberately NOT used, so what is exercised is exactly the commit
//! ack tier under test.
//!
//! Burst protocol (no spawn-before-kill race): one real client session per
//! burst write is connected BEFORE that cycle's acknowledged series (the
//! harness's bounded, named `CONNECT_ATTEMPTS` wait plus an outer bounded
//! deadline); each spawned task then polls its pair-write future EXACTLY
//! ONCE and signals the outcome over a bounded mpsc channel; the
//! still-`Pending` request future is dropped unobserved and the leader is
//! killed only after every task signaled its first poll AND was reaped
//! through its JoinHandle under an explicit deadline. A first poll that
//! reaches `Ready(Ok)` with a committed transaction IS a full response —
//! that row is classified as acknowledged.
//!
//! PLAIN-WORDS LIMITATION — NO ADMISSION EVIDENCE: the burst tasks that
//! saw only a first `Pending` poll are labelled ATTEMPTED /
//! OUTCOME-UNKNOWN, never "in-flight" and never "admitted". Public test
//! code cannot observe the moment the client completed writing its
//! request: `Client::execute`/`roundtrip` are public, but the pending-map
//! registration and the socket writer are private, and
//! `write_frame_prereserved` is not exposed through the client (the write
//! is awaited around `request.rs:640`; response assembly starts after
//! `request.rs:676`). The missing seam is a PUBLIC, test-supported
//! indication that the full framed request was written AND flushed to the
//! transport before awaiting the response. Until that seam exists, a
//! first `Pending` poll proves only that the request future was genuinely
//! started — NOT that its bytes reached the server, and NOT that the
//! transaction was admitted anywhere.
//!
//! Documented promise encoded (guide 02-durability, §1): `buffered` acks
//! after the local WAL write and survives a process crash (`kill -9`);
//! `synced` acks after a coalesced WAL fsync. Both therefore assert the
//! STRONG property for acknowledged rows: every acked row present with its
//! exact acknowledged value after every kill. For every ATTEMPTED row the
//! all-or-nothing post-restart assertion holds: absent from BOTH tables,
//! or present in BOTH tables with its exact intended value. That split
//! assertion does NOT prove admission — it proves the transaction was
//! applied atomically or not at all.
//!
//! Default 5 same-directory kill/restart cycles per tier, raising only via
//! `SHAMIR_CRASH_CYCLES` (absent or unparsable → default). Burst size
//! varies deterministically per cycle. Every wait is bounded and named:
//! the harness `BOOT_DEADLINE` / `CONNECT_ATTEMPTS`, plus the outer
//! `PORT_LEASE_DEADLINE`, `SPAWN_DEADLINE`, `ADMIN_LOGIN_DEADLINE`,
//! `BURST_CONNECT_DEADLINE`, `ACK_WRITE_DEADLINE`, `BURST_ATTEMPT_DEADLINE`,
//! `BURST_REAP_DEADLINE`, `KILL_REAP_DEADLINE`, `SETUP_CONTROL_DEADLINE`
//! and `VERIFY_DEADLINE`
//! below; no sleeps as synchronization. The port-lease reservation runs
//! under `spawn_blocking` inside an outer timeout: that bounds the test
//! caller, although a blocking closure whose internal loop hangs cannot
//! itself be canceled. All waits
//! are bounded, so no FlakeGuard watchdog is armed (`FlakeGuard::new`);
//! per-cycle marks and notes are preserved. A live leader is SIGKILLed
//! and reaped under an explicit deadline even when an assertion panics
//! (`catch_unwind` in [`run_mode`], then bounded cleanup, then
//! `resume_unwind`); there is no async `Drop`.

use std::collections::BTreeMap;
use std::panic::{resume_unwind, AssertUnwindSafe};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use futures_util::FutureExt;
use shamir_client::Client;
use shamir_query_types::durability::WalCommitTier;
use shamir_query_types::read::OpSlot;
use shamir_test_diag::FlakeGuard;
use shamir_types::types::value::QueryValue;

use super::super::harness::{child, wire};

const DEFAULT_CYCLES: u32 = 5;
/// Bounded wait for the port-lease reservation (`spawn_blocking` inner
/// call; bounds the caller only — a hung blocking loop cannot be canceled).
const PORT_LEASE_DEADLINE: Duration = Duration::from_secs(10);
/// Bounded wait for each child `spawn_leader` (config write + process spawn).
const SPAWN_DEADLINE: Duration = Duration::from_secs(15);
/// Bounded outer wait for every admin login (`connect_admin` internally
/// polls readiness and retries under `BOOT_DEADLINE`; `handshake_timeout`
/// is `None`, so this outer deadline is the real bound).
const ADMIN_LOGIN_DEADLINE: Duration = Duration::from_secs(120);
/// Bounded wait for every burst client handshake (harness `connect`
/// retries `CONNECT_ATTEMPTS` times internally; this outer deadline keeps
/// even an evasive handshake inside the test's budget).
const BURST_CONNECT_DEADLINE: Duration = Duration::from_secs(90);
/// Bounded wait for each awaited, acknowledged pair write (`put_pair`).
const ACK_WRITE_DEADLINE: Duration = Duration::from_secs(60);
/// Bounded wait for every burst task's first-poll outcome signal.
const BURST_ATTEMPT_DEADLINE: Duration = Duration::from_secs(30);
/// Bounded wait for reaping every burst poll task after its signal.
const BURST_REAP_DEADLINE: Duration = Duration::from_secs(10);
/// Bounded wait wrapping the harness SIGKILL+reap of the leader (also the
/// panic-cleanup bound).
const KILL_REAP_DEADLINE: Duration = Duration::from_secs(10);
/// Bounded wait for the whole post-restart read/verification phase.
const VERIFY_DEADLINE: Duration = Duration::from_secs(120);
/// Bounded wait for each awaited setup/control wire call (`setup_leader`,
/// `set_wal_commit_tier`, `effective_wal_commit`); the post-restart
/// `effective_wal_commit` re-check is additionally covered by the outer
/// `VERIFY_DEADLINE` around the whole verification phase.
const SETUP_CONTROL_DEADLINE: Duration = Duration::from_secs(60);

fn cycle_count() -> u32 {
    match std::env::var("SHAMIR_CRASH_CYCLES")
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
    {
        Some(n) if n >= 1 => n,
        _ => DEFAULT_CYCLES,
    }
}

fn ack_key(cycle: u32, j: u32) -> String {
    format!("ack-{cycle}-{j}")
}

fn ack_value(cycle: u32, j: u32) -> i64 {
    1000 + 10 * i64::from(cycle) + i64::from(j)
}

fn attempt_key(cycle: u32, i: u32) -> String {
    format!("try-{cycle}-{i}")
}

fn attempt_value(cycle: u32, i: u32) -> i64 {
    5000 + 10 * i64::from(cycle) + i64::from(i)
}

/// Rows of `table` as the comparator map id → v, with duplicate IDs
/// observable: a second row with the same id is an assertion failure, not
/// a silent overwrite.
async fn rows_map(client: &Client, table: &str) -> BTreeMap<String, i64> {
    let rows = wire::read_rows(client, table).await;
    let mut map = BTreeMap::new();
    for row in rows {
        let id = row
            .get("id")
            .and_then(QueryValue::as_str)
            .expect("row has id")
            .to_string();
        let v = row
            .get("v")
            .and_then(QueryValue::as_i64)
            .expect("row has v");
        let prior = map.insert(id.clone(), v);
        assert!(
            prior.is_none(),
            "duplicate key {id} in {table}: prior={prior:?} new={v}",
        );
    }
    map
}

/// Outcome of one burst write's first poll, reported by the task.
enum BurstOutcome {
    /// Full response received, transaction committed — an acknowledged
    /// write that MUST survive the kill.
    Committed(String, i64),
    /// Attempt started but the outcome was never observed (first poll
    /// `Pending`) or failed. NO admission evidence exists — see the
    /// module docs; asserted absent-or-exact after recovery only.
    OutcomeUnknown(String, i64),
}

/// Poll `fut` exactly once with a no-op waker and classify the outcome.
/// The `Pending` future is dropped by the caller unobserved: this is NOT
/// awaiting the write acknowledgement.
fn poll_once<
    F: std::future::Future<
        Output = Result<shamir_query_types::batch::BatchResponse, shamir_client::ClientError>,
    >,
>(
    fut: std::pin::Pin<&mut F>,
) -> BurstOutcomePoll {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match fut.poll(&mut cx) {
        Poll::Ready(Ok(response)) => BurstOutcomePoll::ReadyOk(Box::new(response)),
        _ => BurstOutcomePoll::Started,
    }
}

enum BurstOutcomePoll {
    ReadyOk(Box<shamir_query_types::batch::BatchResponse>),
    Started,
}

/// Port-lease reservation under an outer named timeout. The reservation
/// itself is a blocking file-lock loop run via `spawn_blocking`; the
/// timeout bounds the TEST CALLER, but cannot cancel the closure if its
/// internal loop hangs (the blocking thread would linger).
async fn bounded_port_lease() -> child::PortLease {
    let leased = tokio::time::timeout(
        PORT_LEASE_DEADLINE,
        tokio::task::spawn_blocking(child::free_addr),
    )
    .await;
    match leased {
        Ok(Ok(lease)) => lease,
        Ok(Err(join_error)) => panic!("port lease task panicked: {join_error}"),
        Err(_) => panic!(
            "port lease reservation did not complete within \
             {PORT_LEASE_DEADLINE:?}; the spawn_blocking closure itself \
             cannot be canceled if its loop hangs",
        ),
    }
}

/// Child spawn under an outer named deadline (the helper is synchronous
/// fs + process spawn; this keeps even a wedged filesystem bounded).
async fn bounded_spawn(
    data_dir: &std::path::Path,
    addr: std::net::SocketAddr,
) -> child::LeaderChild {
    let spawned = tokio::time::timeout(SPAWN_DEADLINE, child::spawn_leader(data_dir, addr)).await;
    spawned.unwrap_or_else(|_| {
        panic!("leader spawn did not complete within {SPAWN_DEADLINE:?}");
    })
}

/// Admin login under an outer named deadline (`connect_admin` polls
/// readiness and retries internally, with `handshake_timeout: None`, so
/// this outer bound is what terminates the wait).
async fn bounded_admin_login(leader: &child::LeaderChild, phase: &str) -> Client {
    let logged_in = tokio::time::timeout(ADMIN_LOGIN_DEADLINE, child::connect_admin(leader)).await;
    logged_in.unwrap_or_else(|_| {
        panic!("admin login ({phase}) did not complete within {ADMIN_LOGIN_DEADLINE:?}");
    })
}

/// All burst client sessions for one cycle, logged in under an outer
/// named deadline per handshake.
async fn bounded_burst_logins(addr: std::net::SocketAddr, burst: u32, cycle: u32) -> Vec<Client> {
    let mut clients = Vec::with_capacity(burst as usize);
    for _ in 0..burst {
        let connected = tokio::time::timeout(
            BURST_CONNECT_DEADLINE,
            child::connect(addr, child::ADMIN, child::ADMIN_PW),
        )
        .await;
        match connected {
            Ok(client) => clients.push(client),
            Err(_) => panic!(
                "burst client handshake did not complete within \
                 {BURST_CONNECT_DEADLINE:?} (cycle {cycle})",
            ),
        }
    }
    clients
}

/// Awaited pair write under an outer named deadline; `put_pair` asserts
/// the committed transaction ack.
async fn bounded_put_pair(admin: &Client, id: &str, v: i64, cycle: u32, j: u32) {
    let wrote = tokio::time::timeout(ACK_WRITE_DEADLINE, wire::put_pair(admin, id, v)).await;
    wrote.unwrap_or_else(|_| {
        panic!(
            "acknowledged pair write {id} did not complete within \
             {ACK_WRITE_DEADLINE:?} (cycle {cycle}, write {j})",
        )
    });
}

/// One awaited setup/control wire call under a named outer deadline.
/// The client reference is only borrowed for the call itself — no borrow
/// of a temporary survives an await.
async fn bounded_setup_control<F, T>(fut: F, what: &str) -> T
where
    F: std::future::Future<Output = T>,
{
    let done = tokio::time::timeout(SETUP_CONTROL_DEADLINE, fut).await;
    done.unwrap_or_else(|_| {
        panic!("setup/control call {what} did not complete within {SETUP_CONTROL_DEADLINE:?}");
    })
}

/// SIGKILL + reap the live leader, if any, under an explicit deadline;
/// clears the slot so cleanup never kills an already-killed child.
async fn bounded_kill(leader_slot: &mut Option<child::LeaderChild>, phase: &str) {
    if let Some(leader) = leader_slot.as_mut() {
        let killed = tokio::time::timeout(KILL_REAP_DEADLINE, child::kill(leader)).await;
        assert!(
            killed.is_ok(),
            "leader SIGKILL+reap did not finish within {KILL_REAP_DEADLINE:?} ({phase})",
        );
        *leader_slot = None;
    }
}

/// Post-restart verification under an outer named deadline: acked rows
/// exact, each ATTEMPTED (outcome-unknown) transaction wholly absent or
/// wholly present (both tables agreeing), no unknown rows, no duplicate
/// keys, tier persisted, boot+reads error-free.
async fn bounded_verify(
    admin: &Client,
    tier: WalCommitTier,
    acked: &[(String, i64)],
    attempted: &[(String, i64)],
    cycle: u32,
) {
    let verified = tokio::time::timeout(
        VERIFY_DEADLINE,
        verify_after_restart(admin, tier, acked, attempted),
    )
    .await;
    assert!(
        verified.is_ok(),
        "post-restart verification did not finish within {VERIFY_DEADLINE:?} (cycle {cycle})",
    );
}

async fn verify_after_restart(
    admin: &Client,
    tier: WalCommitTier,
    acked: &[(String, i64)],
    attempted: &[(String, i64)],
) {
    let effective = wire::effective_wal_commit(admin).await;
    assert_eq!(
        effective, tier,
        "WAL commit tier did not survive the restart",
    );
    let items = rows_map(admin, wire::TABLES[0]).await;
    let audit = rows_map(admin, wire::TABLES[1]).await;

    for (key, expected) in acked {
        assert_eq!(
            items.get(key),
            Some(expected),
            "ACKNOWLEDGED items row {key} lost after kill -9 (wal_commit={tier:?})",
        );
        assert_eq!(
            audit.get(key),
            Some(expected),
            "ACKNOWLEDGED audit row {key} lost after kill -9 (wal_commit={tier:?})",
        );
    }

    for (key, expected) in attempted {
        let in_items = items.get(key);
        let in_audit = audit.get(key);
        assert_eq!(
            in_items.is_some(),
            in_audit.is_some(),
            "attempted (outcome-unknown) transaction split across tables \
             at key {key}: items={in_items:?} audit={in_audit:?}",
        );
        if let Some(got) = in_items {
            assert_eq!(
                got, expected,
                "partially written attempted row {key}: items={got:?} expected={expected}",
            );
            assert_eq!(
                in_audit,
                Some(expected),
                "attempted row {key} disagrees across tables",
            );
        }
    }

    let mut allowed: BTreeMap<&str, i64> = BTreeMap::new();
    for (key, v) in acked {
        allowed.insert(key.as_str(), *v);
    }
    for (key, v) in attempted {
        allowed.insert(key.as_str(), *v);
    }
    for (table, rows) in [(&wire::TABLES[0], &items), (&wire::TABLES[1], &audit)] {
        for (key, v) in rows {
            assert!(
                allowed.get(key.as_str()) == Some(v),
                "unknown or corrupted row {key}={v:?} in {table}",
            );
        }
    }
}

/// Test entry: run the guarded body; on panic, first SIGKILL+reap the
/// live leader under an explicit deadline, THEN resume the original
/// panic. No async `Drop` anywhere.
async fn run_mode(tier: WalCommitTier) {
    let result = AssertUnwindSafe(run_panic_guarded(tier))
        .catch_unwind()
        .await;
    if let Err(payload) = result {
        resume_unwind(payload);
    }
}

async fn run_panic_guarded(tier: WalCommitTier) {
    let cycles = cycle_count();
    let guard = FlakeGuard::new(format!("crash_acked_{tier:?}"));
    guard.note("wal_commit", format!("{tier:?}"));
    guard.note("cycles", cycles.to_string());

    // Track whether a leader child is alive so panic cleanup does not
    // call kill on an already-killed leader.
    let mut leader_slot: Option<child::LeaderChild> = None;
    let result = AssertUnwindSafe(run_cycles(tier, cycles, &guard, &mut leader_slot))
        .catch_unwind()
        .await;

    if leader_slot.is_some() {
        let leader = leader_slot
            .as_mut()
            .expect("leader slot holds a live child");
        match tokio::time::timeout(KILL_REAP_DEADLINE, child::kill(leader)).await {
            // Non-panicking on purpose: a panic here (outside the caught
            // region) would mask the ORIGINAL panic payload below.
            Ok(()) => drop(leader_slot.take()),
            Err(_) => eprintln!(
                "panic cleanup: leader SIGKILL+reap did not finish within \
                 {KILL_REAP_DEADLINE:?}; the child may outlive this test",
            ),
        }
    }

    if let Err(payload) = result {
        resume_unwind(payload);
    }
}

async fn run_cycles(
    tier: WalCommitTier,
    cycles: u32,
    guard: &FlakeGuard,
    leader_slot: &mut Option<child::LeaderChild>,
) {
    let root = tempfile::tempdir().expect("temp root");
    let leader_dir = root.path().join("leader");
    let port_lease = bounded_port_lease().await;
    let addr = port_lease.addr;

    *leader_slot = Some(bounded_spawn(&leader_dir, addr).await);
    let leader = leader_slot.as_ref().expect("leader just spawned");
    let mut admin = bounded_admin_login(leader, "initial").await;
    bounded_setup_control(wire::setup_leader(&admin), "setup_leader").await;
    bounded_setup_control(
        wire::set_wal_commit_tier(&admin, tier),
        "set_wal_commit_tier",
    )
    .await;
    let effective =
        bounded_setup_control(wire::effective_wal_commit(&admin), "effective_wal_commit").await;
    assert_eq!(
        effective, tier,
        "server did not adopt the requested WAL commit tier",
    );
    guard.note("effective_wal_commit", format!("{effective:?}"));

    // Acknowledged (awaited / fully-acked, exact) and attempted
    // (outcome-unknown, absent-or-exact) sets, accumulated across
    // same-directory cycles.
    let mut acked: Vec<(String, i64)> = Vec::new();
    let mut attempted: Vec<(String, i64)> = Vec::new();

    // ALL client logins for cycle 0 — admin is already up; the burst
    // sessions are connected BEFORE cycle 0's acknowledged series, so no
    // login waits between ack and kill.
    let mut cycle: u32 = 0;
    let mut burst = 2 + (cycle % 3);
    let mut clients = Some(bounded_burst_logins(addr, burst, cycle).await);

    loop {
        // Deterministic acked series; each write awaited to a committed
        // transaction ack (`put_pair` asserts it), value recorded.
        for j in 0..3 {
            let key = ack_key(cycle, j);
            let v = ack_value(cycle, j);
            bounded_put_pair(&admin, &key, v, cycle, j).await;
            acked.push((key, v));
        }
        guard.mark(format!("cycle{cycle} acked={}", acked.len()));
        guard.note("acked_rows_total", acked.len().to_string());

        // Burst phase. The burst clients were connected BEFORE the acked
        // series of this cycle; no task is still connecting when the
        // leader dies.
        let (attempt_tx, mut attempt_rx) = tokio::sync::mpsc::channel(burst as usize);
        let mut burst_tasks = Vec::with_capacity(burst as usize);
        let burst_clients = clients
            .take()
            .expect("burst sessions logged in before the series");
        let dict = crate::common::repo_field_dict(&admin, wire::DB, wire::REPO, &["id", "v"]).await;
        for (i, client) in burst_clients.into_iter().enumerate() {
            let key = attempt_key(cycle, i as u32);
            let v = attempt_value(cycle, i as u32);
            let tx = attempt_tx.clone();
            // The request is lowered through the dictionary OUTSIDE the
            // spawned task: the Rc resolver is not Send, so it must not be
            // captured across the task boundary.
            let request = wire::pair_batch(dict.as_ref(), &key, v);
            let task = tokio::spawn(async move {
                // Poll the pair-write future exactly once; on `Pending`
                // drop it unobserved (request canceled, response never
                // read); on `Ready(Ok)` classify by the transaction ack.
                // The future lives only inside this block: it is dropped (the
                // request canceled) BEFORE the signal below is sent.
                let outcome = {
                    let mut fut = std::pin::pin!(client.execute(wire::DB, request));
                    match poll_once(fut.as_mut()) {
                        BurstOutcomePoll::ReadyOk(response) => {
                            let committed = response.results.contains_key(&OpSlot(0))
                                && response
                                    .transaction
                                    .as_ref()
                                    .is_some_and(|tx| tx.is_committed() && tx.error.is_none());
                            if committed {
                                BurstOutcome::Committed(key, v)
                            } else {
                                BurstOutcome::OutcomeUnknown(key, v)
                            }
                        }
                        BurstOutcomePoll::Started => BurstOutcome::OutcomeUnknown(key, v),
                    }
                };
                let _ = tx.send(outcome).await;
            });
            burst_tasks.push(task);
        }
        drop(attempt_tx);

        // Bounded, named wait: every task signals its first poll; only
        // then is the leader killed.
        let mut committed_in_burst: Vec<(String, i64)> = Vec::new();
        for i in 0..burst {
            let signal = tokio::time::timeout(BURST_ATTEMPT_DEADLINE, attempt_rx.recv()).await;
            match signal {
                Ok(Some(outcome)) => match outcome {
                    BurstOutcome::Committed(key, v) => {
                        committed_in_burst.push((key, v));
                    }
                    BurstOutcome::OutcomeUnknown(key, v) => attempted.push((key, v)),
                },
                Ok(None) => panic!(
                    "burst attempt channel closed after {i} of {burst} signals (cycle {cycle})"
                ),
                Err(_) => panic!(
                    "burst tasks did not signal their first poll within \
                     {BURST_ATTEMPT_DEADLINE:?} (cycle {cycle}, {i} of {burst})"
                ),
            }
        }
        let burst_committed = committed_in_burst.len();
        acked.extend(committed_in_burst);
        guard.note("attempted_unknown_total", attempted.len().to_string());
        guard.note("burst_committed_pre_kill", burst_committed.to_string());
        guard.mark(format!(
            "cycle{cycle} burst_attempted={burst} acked_total={}",
            acked.len(),
        ));

        // Reap every burst poll task under an explicit named deadline: the
        // signal channel shows the first poll happened, only the JoinHandle
        // shows the task finished and dropped its request future.
        for (i, task) in burst_tasks.into_iter().enumerate() {
            let reaped = tokio::time::timeout(BURST_REAP_DEADLINE, task).await;
            let joined = reaped.unwrap_or_else(|_| {
                panic!(
                    "burst poll task {i} of {burst} did not finish within \
                     {BURST_REAP_DEADLINE:?} (cycle {cycle})",
                )
            });
            if let Err(join_error) = joined {
                panic!("burst poll task {i} panicked (cycle {cycle}): {join_error}");
            }
        }

        bounded_kill(leader_slot, &format!("cycle {cycle} kill")).await;
        guard.mark(format!("cycle{cycle} killed"));

        *leader_slot = Some(bounded_spawn(&leader_dir, addr).await);
        let restarted = leader_slot.as_ref().expect("leader just respawned");
        admin = bounded_admin_login(restarted, "restart").await;
        guard.mark(format!("cycle{cycle} restarted"));

        // Next cycle's burst sessions are logged in BEFORE this
        // restart's verification and the next cycle's acknowledgements.
        let next = cycle + 1;
        let final_cycle = next >= cycles;
        if !final_cycle {
            burst = 2 + (next % 3);
            clients = Some(bounded_burst_logins(addr, burst, next).await);
        }
        bounded_verify(&admin, tier, &acked, &attempted, cycle).await;
        guard.mark(format!("cycle{cycle} verified"));

        if final_cycle {
            // Nothing is written after the last kill beyond this
            // verification; leave a clean state by killing the final
            // leader before the temp dir drops.
            bounded_kill(leader_slot, "final cleanup").await;
            guard.mark("final cleanup killed");
            break;
        }
        cycle = next;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crash_kill_acked_buffered_wal_commit_survives_process_kill() {
    run_mode(WalCommitTier::Buffered).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crash_kill_acked_synced_wal_commit_survives_process_kill() {
    run_mode(WalCommitTier::Synced).await;
}

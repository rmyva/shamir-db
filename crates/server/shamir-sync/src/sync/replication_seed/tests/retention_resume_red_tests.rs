#![cfg(unix)]

//! RED ORACLE for task #2199 — delayed seed resume after export/install when
//! the source certified a retention gap past the seed bookmark while the
//! follower install was still INCOMPLETE.
//!
//! What is REAL in this test (no synthetic Hello, no faked retention):
//! 1. a real disk-backed source (`ShamirDb` + raw Fjall repo) with real
//!    committed rows and a real publication;
//! 2. a real export (`export_open`, the production exporter body — invoked
//!    directly only to keep the live source handle open in-process; the
//!    `MaintenanceOpen` exclusive `.shamir.lock` is NOT taken here);
//! 3. a real, INTERRUPTED install: `install_with`'s durable-boundary seam
//!    parks the installer at boundary 6 — after one genuinely imported and
//!    flushed row — via a Send-safe handshake (a `tokio::sync::Notify`
//!    parked signal plus the mpsc release `Receiver` behind
//!    `Arc<std::sync::Mutex<..>>`, keeping the captured closure `Sync` and
//!    the spawned future `Send`); the test awaits the signal with a bounded
//!    `tokio::time::timeout` on a multi-thread runtime (no sleeps in the
//!    handshake);
//! 4. real retention ON THE SOURCE while the install is parked: bounded
//!    512 KiB rows written in TWO complete independent pressure cycles
//!    through ordinary commits, each cycle of volume = cap + 2*segment
//!    followed by an EXPLICIT production drain (`repo.drainer().drain_all`);
//!    the source's autonomous background drainer is disabled for this open
//!    with the production test seam
//!    (`RepoInstance::disable_background_drainer_for_test_support`,
//!    `shamir-db/test-util`), so no background checkpoint/truncate can race
//!    the cap overflow and every drain is test-controlled and deterministic
//!    in ordering. Pressure is verified with the actual WAL observable
//!    (`wal_group().wal_size_bytes()` advances per cycle), the retention
//!    observable `sealed_retained_bytes()` exceeding the policy cap BEFORE
//!    each explicit drain (the real sealed-WAL pressure that retention
//!    acts on), plus the retention-gate overflow counter `wal_retention_metrics()[2]`
//!    increasing per cycle; `clean_horizon` / `certified_gap_interval` are
//!    recorded after the final cycle (the gap is NOT asserted to cross the
//!    seed bookmark — a correct source-side hold may legitimately prevent
//!    crossing);
//! 5. the real offline seed subscription APIs (`install_seed_profile`,
//!    `install_seed_subscription` with a paused
//!    `CreateSubscriptionOp`), the real `SubscriptionSupervisor` (its
//!    constructor installs the production resume probe over an
//!    `InProcessReplSource` wrapping the live source), and the real admin
//!    Resume path (`alter_subscription("sub").resume()` executed as
//!    `Actor::System`, which the `Manage(Root)` replication-mutation
//!    authorization requires);
//! 6. the real follower apply loop: a wrapped `ReplSource` handshake
//!    observes the follower's next pull requested from the durable
//!    bookmark+1, then the postcondition waits (yield-bounded, no sleeps)
//!    for the follower's durable bookmark to reach the source's committed
//!    state. The supervisor is stopped and joined before the test exits.
//!
//! TEARDOWN (proven neighbor pattern, `install/subscription/tests/
//! disk_tests.rs:57-81`): the install/pressure phase runs and completes in
//! its own runtime; the installer task is joined and the source handles are
//! dropped, then that runtime is dropped entirely before the destination
//! (and the source) are reopened under a NEW runtime with the neighbor's
//! bounded retry (background store handles release the Fjall lock only when
//! the dropped runtime tears its tasks down). No test-only mocking.
//!
//! EXPECTED (design intent): a completed-seed bookmark B must remain
//! resumable after the source certifies retention pressure while the
//! install was outstanding, and the resumed follower must converge to the
//! source's committed state — the source must not retire the journal range
//! an outstanding seed still needs (see the report's design note: a
//! persistent, bounded, renewable source-side hold is the required fix).
//! CURRENT behavior refuses the resume with `SeedRefusal::HorizonAboveBookmark`
//! when the certified gap passes the bookmark, so the strict
//! expected-success assertions stay red until that defect is fixed; a
//! correct hold that suppresses gap crossing still satisfies them.
//!
//! Full interrupted-install retry/restart semantics are deliberately NOT
//! re-tested here: `install/tests/disk_tests.rs` already proves
//! completed-attempt adoption and fresh-attempt restart at every
//! publication boundary.

use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use shamir_db::access::Actor;
use shamir_db::engine::repo::durability_policy::effective_wal_segment_bytes;
use shamir_db::engine::repo::{BoxRepoFactory, DurabilityPolicy, RepoConfig, SeedReceipt};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::value::QueryValue;
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{alter_subscription, publication, repl_scope};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::response::BatchResponseExt;
use shamir_query_builder::write::insert;
use shamir_query_types::admin::{
    CreateSubscriptionOp, ReplDirection, ReplMode, ReplScope, ReplStream,
};
use shamir_query_types::read::QueryRecord;
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::{ReplicationServe, RetentionOverflow, WalCommitTier};

use crate::replication::error::ReplError;
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;
use crate::replication::supervisor::{ReplSourceFactory, Subscription, SubscriptionSupervisor};
use crate::replication_seed::exporter::export_open;
use crate::replication_seed::{install_with, Manifest};

/// Per-row payload: large enough that the retention volume is bounded in
/// row count, far below the 16 MiB seed row/frame limits.
const RETENTION_ROW_BYTES: usize = 512 * 1024;

/// Multi-thread runtime: the parked installer task and the test body must
/// progress on distinct workers while the installer blocks inside its
/// synchronous boundary callback.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap()
}

fn owner() -> Actor {
    Actor::User(42)
}

/// Production durability override: retention cap at the validated minimum
/// (2 × effective segment bytes) with `DeclareGap`, so ordinary commit
/// growth deterministically overflows retention once the retained sealed WAL
/// exceeds the cap. The autonomous background drainer is disabled for this
/// open via the production test seam, so every drain below is explicit and
/// no background checkpoint/truncate can preempt the cap overflow.
async fn source_fixture(root: &Path) -> ShamirDb {
    let source = ShamirDb::init(SystemStoreConfig::Fjall(root.join("shamir_db_meta.redb")))
        .await
        .unwrap();
    let owner = owner();
    source.create_db_as("app", owner.clone()).await.unwrap();
    let config = RepoConfig::new("main", BoxRepoFactory::fjall_raw(root.join("data")))
        .add_table(TableConfig::new("items"));
    source.add_repo_as("app", config, owner).await.unwrap();
    let instance = source.get_db("app").unwrap().get_repo("main").unwrap();
    let segment = effective_wal_segment_bytes();
    instance
        .set_durability(DurabilityPolicy::new(
            WalCommitTier::Buffered,
            segment.saturating_mul(2),
            RetentionOverflow::DeclareGap,
            ReplicationServe::Durable,
        ))
        .unwrap();
    instance.disable_background_drainer_for_test_support();
    source
}

/// Commit-success receipt (same pattern as
/// `replication/tests/read_after_replication_tests.rs:76-104`): an aborted
/// transaction is still an `Ok` response, so each write asserts the
/// transaction status is `committed` and the insert actually inserted.
async fn execute_committed(source: &ShamirDb, batch: &Batch) {
    let owner = owner();
    let response = source
        .execute_as(owner, "app", &batch.build())
        .await
        .unwrap();
    assert!(!response.results.contains_key("__error"), "{response:?}");
    assert!(
        response
            .transaction()
            .is_some_and(|tx| tx.status == "committed"),
        "write transaction must be committed, got {response:?}",
    );
    let result = response.result("i").expect("insert result");
    assert_eq!(result.records.len(), 1, "exactly one inserted row");
    assert!(
        matches!(&result.records[0], QueryRecord::Inserted(_)),
        "expected an inserted record, got {result:?}",
    );
}

async fn write_rows(source: &ShamirDb, base: usize, count: usize) {
    for index in base..(base + count) {
        let mut batch = Batch::new();
        batch.id(format!("row-{index}"));
        batch.transactional();
        batch.insert(
            "i",
            insert("items").rows([doc! {
                "id" => format!("k{index}"),
                "v" => index as i64,
            }]),
        );
        execute_committed(source, &batch).await;
    }
}

/// Bounded-volume growth: enough realistically sized rows that the SEALED
/// retained WAL exceeds the retention cap (the cap only counts sealed
/// segments, so the volume overshoots by two segment widths).
async fn write_retention_volume(source: &ShamirDb, base: usize, total_bytes: u64) {
    let row_bytes = u64::try_from(RETENTION_ROW_BYTES).expect("row bytes fit u64");
    let count = usize::try_from(total_bytes / row_bytes).expect("row count fits usize");
    for index in base..(base + count) {
        let mut batch = Batch::new();
        batch.id(format!("bulk-{index}"));
        batch.transactional();
        batch.insert(
            "i",
            insert("items").rows([doc! {
                "id" => format!("k{index}"),
                "v" => "x".repeat(RETENTION_ROW_BYTES),
            }]),
        );
        execute_committed(source, &batch).await;
    }
}

/// Bounded destination/source reopen after a runtime teardown: the dropped
/// runtime releases the Fjall locks while tearing down its background tasks,
/// so retry instead of racing the teardown (the proven neighbor pattern of
/// `crates/server/shamir-sync/src/sync/replication_seed/install/subscription/tests/disk_tests.rs:64-80`).
async fn reopen_with_retry<T, E, F, Fut>(mut open: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
    E: std::fmt::Debug,
{
    for _ in 0..100 {
        if let Ok(opened) = open().await {
            return opened;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    open().await.expect("store still locked after retries")
}

/// Everything the resume phase needs from the install/pressure phase. The
/// retention counters do not survive a reopen; the observed values are
/// carried across the runtime boundary instead.
struct InstallPhase {
    receipt: SeedReceipt,
    overflow_baseline: u64,
    overflow_final: u64,
    clean_horizon: u64,
    gap: Option<(u64, u64)>,
    source_version: u64,
}

/// Follower-loop transport: the REAL `InProcessReplSource` over the live
/// source, wrapped to make the follower's pull progress observable — the
/// first pull requested from STRICTLY ABOVE the parked seed bookmark is the
/// handshake proving the resumed loop reads from the durable bookmark+1.
struct ProgressSource {
    inner: InProcessReplSource,
    progress: Arc<PullProgress>,
}

struct PullProgress {
    /// Highest `from_version` observed on any `pull` (0 = none yet).
    highest_from: std::sync::Mutex<u64>,
    notify: tokio::sync::Notify,
}

impl PullProgress {
    fn new() -> Self {
        Self {
            highest_from: std::sync::Mutex::new(0),
            notify: tokio::sync::Notify::new(),
        }
    }

    fn record(&self, from_version: u64) {
        let mut highest = self.highest_from.lock().expect("pull progress lock");
        if from_version > *highest {
            *highest = from_version;
        }
        self.notify.notify_one();
    }
}

#[async_trait]
impl ReplSource for ProgressSource {
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError> {
        self.inner.hello(node_id).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        self.progress.record(from_version);
        self.inner
            .pull(db, repo, from_version, limit, wait_ms)
            .await
    }
}

/// Resolve once the handshake flag shows a pull requested from strictly
/// above `bookmark` — the follower's next pull after Resume is requested
/// from durable bookmark+1. Yield-bounded (same precedent as
/// `wait_until_bookmark_covers`, no sleeps) so a broken supervisor fails
/// fast instead of hanging CI; Notify plus recheck keeps the
/// no-lost-wakeup discipline.
async fn wait_for_pull_beyond(progress: &PullProgress, bookmark: u64) {
    for _ in 0..10_000 {
        let notified = progress.notify.notified();
        if *progress.highest_from.lock().expect("pull progress lock") > bookmark {
            return;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::task::yield_now() => {}
        }
    }
    panic!(
        "no pull requested from above bookmark {bookmark} within the \
         yield bound (supervisor may be broken)"
    );
}

/// Yield-bounded wait for the REAL convergence postcondition: the
/// follower's durable bookmark of `app/main` reaches `version` (same
/// yield-loop precedent as `lease_gate_tests::wait_until_bookmark_covers`;
/// no sleeps).
async fn wait_until_bookmark_covers(follower: &ShamirDb, version: u64) {
    for _ in 0..10_000 {
        let bookmark = follower
            .get_db("app")
            .and_then(|db| db.get_repo("main"))
            .expect("follower repo")
            .replication_bookmark()
            .await
            .expect("follower bookmark");
        if bookmark >= version {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("follower bookmark of app/main never reached v{version}");
}

/// Read the committed rows of `app/main` through the typed query builder
/// and return them sorted by `id` (canonical order for equality compare).
async fn committed_rows(db: &ShamirDb) -> Vec<QueryValue> {
    let mut batch = Batch::new();
    batch.query("rows", Query::from("items"));
    let response = db.execute("app", &batch.build()).await.unwrap();
    let result = &response.results["rows"];
    assert!(!result.skipped);
    assert!(result.corrupt_records.is_empty(), "{result:?}");
    let mut rows: Vec<_> = result
        .records
        .iter()
        .map(|record| record.as_value().into_owned())
        .collect();
    rows.sort_by(|left, right| {
        left.get("id")
            .and_then(QueryValue::as_str)
            .cmp(&right.get("id").and_then(QueryValue::as_str))
    });
    rows
}

/// Failure-path safety: releases the parked installer even if a pressure
/// assertion fails while the test holds the release channel.
struct ReleaseOnDrop(std::sync::mpsc::Sender<()>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// PHASE 1: export a seed at version B, PARK the real installer after its
/// first genuinely imported/flushed row via the Send-safe handshake
/// (Notify + mutex-guarded mpsc receiver — the captured closure stays
/// `Sync`, so the spawned install future is `Send`), then drive TWO
/// complete retention pressure cycles with the background drainer disabled
/// and explicit production drains. Returns the phase facts; the source
/// handles are dropped by the caller before its runtime ends.
async fn install_and_pressure_phase(
    source_root: &Path,
    follower_root: &Path,
    artifact: &Path,
) -> InstallPhase {
    let source = source_fixture(source_root).await;
    let repo = source.get_db("app").unwrap().get_repo("main").unwrap();

    // A real publication on the source (served verbatim in the Hello).
    let mut batch = Batch::new();
    batch.id(1);
    batch.op(
        "pub",
        publication("pub").scope(repl_scope("app").repo("main").build()),
    );
    let response = source.execute("app", &batch.build()).await.unwrap();
    assert!(!response.results.contains_key("__error"), "{response:?}");

    // Settle the pre-seed history so the export horizon is stable.
    write_rows(&source, 0, 2).await;
    repo.drainer().drain_all(repo.core()).await.unwrap();

    // Real export path (production exporter body, no `.shamir.lock`).
    let hash = export_open(&source, "app", "main", artifact, 1024)
        .await
        .unwrap();
    let manifest: Manifest = crate::replication_seed::codec::decode(
        &std::fs::read(artifact.join("manifest.mpack")).unwrap(),
    )
    .unwrap();
    assert_eq!(crate::replication_seed::verify(artifact).unwrap(), hash);

    // Park the REAL installer at boundary 6 — after one genuinely imported
    // AND flushed row. The callback signals the parked Notify, then blocks
    // synchronously on the mutex-guarded release receiver until the test
    // body releases after the retention phase. All captured state is
    // `Send + Sync`, so the spawned future is `Send`.
    let parked_bookmark = manifest.version;
    let parked = Arc::new(tokio::sync::Notify::new());
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    // Release guard installed BEFORE spawning: any panic or failed
    // assertion cannot strand the parked worker.
    let release = ReleaseOnDrop(release_tx.clone());
    let boundary_first = Arc::new(AtomicBool::new(false));
    let installer = {
        let data_dir = follower_root.to_path_buf();
        let artifact = artifact.to_path_buf();
        let hash = hash.clone();
        let parked_callback = parked.clone();
        let boundary_first = boundary_first.clone();
        let release_rx = Arc::new(Mutex::new(release_rx));
        tokio::spawn(async move {
            install_with(&data_dir, "app", "main", &artifact, &hash, move |at| {
                if at == 6 && !boundary_first.swap(true, Ordering::SeqCst) {
                    // Signal parked, then stay parked until the test body
                    // releases after the retention phase.
                    parked_callback.notify_one();
                    let _ = release_rx.lock().expect("release receiver lock").recv();
                }
                Ok(())
            })
            .await
        })
    };
    let parked_signal = parked.notified();
    tokio::time::timeout(Duration::from_secs(120), parked_signal)
        .await
        .expect("installer must signal parked at the boundary seam");

    // Retention pressure DURING the incomplete install: TWO complete
    // independent pressure cycles of realistic rows, each followed by the
    // EXPLICIT production drainer/retention path on the still-open source
    // (the background drainer is disabled for this open, so no autonomous
    // drain can checkpoint/truncate mid-cycle).
    let segment = effective_wal_segment_bytes();
    let cap = segment.saturating_mul(2);
    // Cap only counts SEALED segments: overshoot by two segment widths.
    let volume = cap.saturating_add(segment.saturating_mul(2));
    let overflow_baseline = repo.wal_retention_metrics()[2];
    let mut overflow_before_cycle = overflow_baseline;
    let row_bytes = u64::try_from(RETENTION_ROW_BYTES).expect("RETENTION_ROW_BYTES fits u64");
    let rows_per_cycle = usize::try_from(volume / row_bytes).expect("row count fits usize");
    let mut next_row = usize::try_from(manifest.version).expect("seed version fits usize");
    for cycle in 0..2usize {
        // Actual WAL observable: the retained WAL must ADVANCE with the
        // cycle's writes before any retention verdict is drawn.
        let wal_before = repo.wal_group().await.unwrap().wal_size_bytes();
        next_row = next_row
            .checked_add(rows_per_cycle)
            .expect("row id overflow");
        write_retention_volume(&source, next_row - rows_per_cycle, volume).await;
        let wal_after = repo.wal_group().await.unwrap().wal_size_bytes();
        assert!(
            wal_after > wal_before,
            "fixture precondition (cycle {cycle}): the source WAL must advance \
             with the cycle's commits (before {wal_before}, after {wal_after})"
        );
        // Actual retention observable (same chain as
        // `retention_tests.rs:180-185`): the SEALED retained WAL must
        // already exceed the policy cap BEFORE the explicit drain, so the
        // per-cycle overflow counter proves retention acted on real
        // sealed-segment pressure, not just raw WAL growth.
        let sealed_retained = repo
            .wal_group()
            .await
            .unwrap()
            .sealed_retained_bytes()
            .await
            .unwrap();
        assert!(
            sealed_retained > cap,
            "fixture precondition (cycle {cycle}): sealed retained bytes must \
             exceed the retention cap before the explicit drain \
             (sealed {sealed_retained}, cap {cap})"
        );
        repo.drainer().drain_all(repo.core()).await.unwrap();
        let overflow_after_cycle = repo.wal_retention_metrics()[2];
        assert!(
            overflow_after_cycle > overflow_before_cycle,
            "fixture precondition (cycle {cycle}): retention overflow \
             events must increase per cycle (before \
             {overflow_before_cycle}, after {overflow_after_cycle})"
        );
        overflow_before_cycle = overflow_after_cycle;
    }

    // Independent pressure evidence, recorded after the final cycle: the
    // sealed retained WAL exceeded the cap before each drain, the overflow
    // counter increased per cycle, the WAL advanced, and the
    // covered prefix J / certified gap interval (persisted recovery-gap
    // marker) are OBSERVED, not asserted against the seed bookmark — a
    // correct hold may legitimately prevent the gap from crossing it.
    let overflow_final = repo.wal_retention_metrics()[2];
    assert!(
        overflow_final > overflow_baseline,
        "fixture precondition: retention overflow events must increase \
         (before {overflow_baseline}, after {overflow_final})"
    );
    let clean_horizon = repo.clean_horizon().await.unwrap();
    let gap = repo.certified_gap_interval().await.unwrap();
    let source_version = repo.current_commit_version().await.unwrap();

    drop(release); // release the parked installer
    let receipt: SeedReceipt = installer
        .await
        .expect("installer task must not panic while parked")
        .expect("parked install must complete after release");
    assert_eq!(receipt.source_version, parked_bookmark);
    drop(repo);
    drop(source);

    InstallPhase {
        receipt,
        overflow_baseline,
        overflow_final,
        clean_horizon,
        gap,
        source_version,
    }
}

/// PHASE 2: under a NEW runtime (the install phase's runtime was dropped
/// entirely, releasing its Fjall locks with its background tasks), reopen
/// the source and the freshly installed destination and drive the real
/// resume + convergence path.
async fn resume_phase(source_root: &Path, follower_root: &Path, phase: &InstallPhase) {
    let source = reopen_with_retry(|| {
        ShamirDb::init(SystemStoreConfig::Fjall(
            source_root.join("shamir_db_meta.redb"),
        ))
    })
    .await;
    // Destination reopen after full install-phase teardown.
    let follower = reopen_with_retry(|| {
        ShamirDb::init_seed(SystemStoreConfig::Fjall(
            follower_root.join("shamir_db_meta.redb"),
        ))
    })
    .await;

    // Real offline seed profile + PAUSED subscription on the follower
    // (filesystem-authorized helpers; no ordinary ACL issue).
    let image = follower.get_db("app").unwrap().get_repo("main").unwrap();
    let receipt = &phase.receipt;
    let bookmark = image.replication_bookmark().await.unwrap();
    assert_eq!(bookmark, receipt.source_version);
    let streams = vec![ReplStream {
        scope: ReplScope {
            db: "app".to_owned(),
            repo: Some("main".to_owned()),
            table: None,
        },
        direction: ReplDirection::Pull,
        mode: ReplMode::ReadOnly,
    }];
    follower
        .install_seed_profile("seed-prof", &streams)
        .await
        .unwrap();
    let op = CreateSubscriptionOp {
        create_subscription: "sub".to_owned(),
        upstream: "in-process".to_owned(),
        publication: "pub".to_owned(),
        profile: "seed-prof".to_owned(),
        paused: true,
    };
    follower
        .install_seed_subscription(&image, receipt, &op)
        .await
        .unwrap();

    // Real supervisor: constructing it installs the production resume
    // probe over the real in-process source; the factory wrapper makes
    // the resumed loop's pull progress observable.
    let progress = Arc::new(PullProgress::new());
    let factory: ReplSourceFactory = {
        let source = source.clone();
        let progress = progress.clone();
        Arc::new(move |_sub: &Subscription| {
            Arc::new(ProgressSource {
                inner: InProcessReplSource::new(source.clone()),
                progress: progress.clone(),
            }) as Arc<dyn ReplSource>
        })
    };
    let follower = Arc::new(follower);
    let supervisor = SubscriptionSupervisor::new(follower.clone(), factory, "follower-seed");

    // Real admin Resume path (Manage(Root) authorization: executed as
    // Actor::System). STRICT expected success: today the fence refuses
    // with SeedRefusal::HorizonAboveBookmark when the certified gap
    // passes the bookmark {bookmark}.
    let mut resume = Batch::new();
    resume.id("resume");
    resume.op(
        "resume",
        alter_subscription("sub")
            .resume()
            .build()
            .expect("resume op builds"),
    );
    let response = follower
        .execute("app", &resume.build())
        .await
        .expect("resume batch executes");
    assert!(
        !response.results.contains_key("__error"),
        "RED: a seed installed to bookmark {bookmark} must stay resumable \
         after the source certified retention pressure while the install \
         was incomplete (overflow events {} -> {}, clean horizon J = {}, \
         certified gap = {:?}, source now at v{}); the missing persistent \
         source-side hold lets retention retire the journal range the \
         follower needs and the resume is refused with \
         HorizonAboveBookmark. Response: {response:?}",
        phase.overflow_baseline,
        phase.overflow_final,
        phase.clean_horizon,
        phase.gap,
        phase.source_version,
    );

    supervisor.reconcile().await;

    // Handshake: the resumed follower's next pull is requested from the
    // durable bookmark+1 — observed through the wrapped real source.
    wait_for_pull_beyond(&progress, bookmark).await;

    // STRICT postcondition: the follower's committed DATA as well as
    // its bookmark match the source's committed state, compared in
    // canonical (id-sorted) order.
    wait_until_bookmark_covers(&follower, phase.source_version).await;
    let converged = follower
        .get_db("app")
        .unwrap()
        .get_repo("main")
        .unwrap()
        .replication_bookmark()
        .await
        .unwrap();
    assert_eq!(
        converged, phase.source_version,
        "the resumed follower must reach the source's committed state"
    );

    let source_rows = committed_rows(&source).await;
    let follower_rows = committed_rows(&follower).await;
    assert_eq!(
        follower_rows, source_rows,
        "resumed follower's committed rows must equal the source's rows"
    );

    // Stop and join the supervisor before the test exits.
    supervisor.begin_stop();
    supervisor.stop_all().await;
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// Export a seed at version B, PARK the real installer after its first
/// genuinely imported/flushed row, then let the source certify retention
/// pressure through ordinary commits + explicit production drains WHILE the
/// install is incomplete. The finished seed MUST still resume through the
/// real admin Resume path and the follower MUST converge to the source's
/// committed state: the outstanding seed pinned the journal range the
/// follower needs. CONDITIONALLY, if the recovery gap advances past B, the
/// source's Hello exposes that gap (`gap_through > B`, with
/// `journal_floor: 0`) and existing resume validation refuses with
/// `SeedRefusal::HorizonAboveBookmark`. This regression does NOT require
/// such a crossing: the strict contract is that resume succeeds whether a
/// correct hold keeps the gap at/below B or current retention lets it
/// cross.
#[test]
fn red_delayed_seed_resume_survives_a_source_retention_advance() {
    let dir = tempfile::tempdir().unwrap();
    let source_root = dir.path().join("source");
    let follower_root = dir.path().join("follower");
    let artifact = dir.path().join("artifact");

    // Install/pressure phase in its own runtime: the installer task is
    // joined, the source handles are dropped, then the runtime itself is
    // dropped so its background tasks release the Fjall locks before any
    // reopen (neighbor teardown pattern; see the module doc).
    let phase = {
        let rt = runtime();
        let phase = rt.block_on(install_and_pressure_phase(
            &source_root,
            &follower_root,
            &artifact,
        ));
        drop(rt);
        phase
    };

    runtime().block_on(resume_phase(&source_root, &follower_root, &phase));
}

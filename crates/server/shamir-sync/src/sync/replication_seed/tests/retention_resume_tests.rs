#![cfg(unix)]

//! Oracle for task #2199: delayed seed resume after export/install while the
//! source was under retention pressure and the follower install was still
//! incomplete. The export's journal hold keeps the certified gap at or below
//! the seed bookmark; the resumed follower converges and the hold is released.
//!
//! What is real here: a disk-backed source with a publication; the production
//! exporter body (without the `.shamir.lock`, so the source handle stays open);
//! the production installer, parked at its boundary seam after one imported
//! row; retention pressure on the source in two cycles of bulk commits, each
//! followed by an explicit `drain_all` (the background drainer is disabled, so
//! nothing checkpoints in between); the offline seed subscription APIs, the
//! supervisor, the admin Resume path and the follower apply loop.
//!
//! The install/pressure phase runs in its own runtime, which is dropped before
//! both sides are reopened under a new one (the Fjall locks are released when
//! its tasks are torn down).
//!
//! Interrupted-install retry is tested in `install/tests/`.

use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use shamir_db::access::Actor;
use shamir_db::engine::repo::durability_policy::effective_wal_segment_bytes;
use shamir_db::engine::repo::{
    BoxRepoFactory, DurabilityPolicy, RepoConfig, SeedHold, SeedReceipt,
};
use shamir_db::engine::table::TableConfig;
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{alter_subscription, publication, repl_scope};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::response::BatchResponseExt;
use shamir_query_builder::write::{insert, Doc};
use shamir_query_types::admin::{
    CreateSubscriptionOp, ReplDirection, ReplMode, ReplScope, ReplStream,
};
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::read::QueryRecord;
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::write::DVal;
use shamir_query_types::{ReplicationServe, RetentionOverflow, WalCommitTier};
use shamir_test_diag::FlakeGuard;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::test_support::field_scope;
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::{PullClaim, ReplSource};
use crate::replication::supervisor::{ReplSourceFactory, Subscription, SubscriptionSupervisor};
use crate::replication_seed::exporter::export_open;
use crate::replication_seed::{install_with, Manifest};

/// Page size of the follower's pulls here: keeps a page of bulk rows small.
const PULL_EVENTS: u32 = 8;

/// WAL segment size of this test, an eighth of the default: the retention cap
/// follows it, so the same pressure needs an eighth of the bytes.
const SEGMENT_BYTES: u64 = 1024 * 1024;

/// Per-row payload: large enough that the retention volume is bounded in
/// row count, far below the 16 MiB seed row/frame limits.
const RETENTION_ROW_BYTES: usize = 128 * 1024;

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
        .add_table(TableConfig::new("items"))
        .add_table(TableConfig::new("bulk"));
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

/// An aborted transaction is still an `Ok` response, so each write asserts the
/// transaction committed and the insert actually inserted.
async fn insert_committed(source: &ShamirDb, table: &str, row: Doc) {
    let (resolver, scope) = field_scope(source, "app", "main", &["id", "v"]).await;
    let mut batch = Batch::new();
    batch.transactional();
    batch.scopes([scope]);
    let handle = batch
        .try_insert("i", insert(table).rows([row]), resolver.as_ref())
        .expect("insert lowers through the dictionary scope");
    let response = source
        .execute_as(owner(), "app", &batch.build())
        .await
        .unwrap();
    assert!(
        response
            .transaction()
            .is_some_and(|tx| tx.status == TransactionStatus::Committed),
        "write transaction must be committed, got {response:?}",
    );
    let result = response.result(&handle).expect("insert result");
    assert_eq!(result.records.len(), 1, "exactly one inserted row");
    assert!(
        matches!(&result.records[0], QueryRecord::Full(_, Some(_))),
        "expected an inserted record, got {result:?}",
    );
}

async fn write_rows(source: &ShamirDb, base: usize, count: usize) {
    for index in base..(base + count) {
        let row = doc! {
            "id" => format!("k{index}"),
            "v" => index as i64,
        };
        insert_committed(source, "items", row).await;
    }
}

/// Bounded-volume growth: enough realistically sized rows that the SEALED
/// retained WAL exceeds the retention cap (the cap only counts sealed
/// segments, so the volume overshoots by two segment widths).
async fn write_retention_volume(source: &ShamirDb, base: usize, total_bytes: u64) {
    let row_bytes = u64::try_from(RETENTION_ROW_BYTES).expect("row bytes fit u64");
    let count = usize::try_from(total_bytes / row_bytes).expect("row count fits usize");
    for index in base..(base + count) {
        let row = doc! {
            "id" => format!("k{index}"),
            "v" => "x".repeat(RETENTION_ROW_BYTES),
        };
        insert_committed(source, "bulk", row).await;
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
    bulk_rows: u64,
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
        let claim = PullClaim::default();
        self.pull_as(db, repo, from_version, limit, wait_ms, claim)
            .await
    }

    async fn pull_as(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
        claim: PullClaim<'_>,
    ) -> Result<ReplResponse, ReplError> {
        self.progress.record(from_version);
        let limit = limit.min(PULL_EVENTS);
        self.inner
            .pull_as(db, repo, from_version, limit, wait_ms, claim)
            .await
    }
}

/// Resolve once a pull was requested from strictly above `bookmark`: the
/// follower's next pull after Resume is requested from durable bookmark+1.
async fn wait_for_pull_beyond(progress: &PullProgress, bookmark: u64) {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let notified = progress.notify.notified();
            if *progress.highest_from.lock().expect("pull progress lock") > bookmark {
                return;
            }
            notified.await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no pull requested from above bookmark {bookmark}"));
}

/// Bounded wait for the convergence postcondition: the follower's durable
/// bookmark of `app/main` reaches `version`. The rows may still be invisible:
/// the bookmark is readable while its commit is being synced to disk, and the
/// rows are published after that.
async fn wait_until_bookmark_covers(follower: &ShamirDb, version: u64, guard: &FlakeGuard) {
    let repo = follower
        .get_db("app")
        .and_then(|db| db.get_repo("main"))
        .expect("follower repo");
    let covered = tokio::time::timeout(Duration::from_secs(90), async {
        let mut last = None;
        loop {
            let at = repo
                .replication_bookmark()
                .await
                .expect("follower bookmark");
            if last.replace(at) != Some(at) {
                guard.mark(format!("bookmark v{at} of v{version}"));
            }
            if at >= version {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if covered.is_err() {
        panic!(
            "follower bookmark of app/main never reached v{version}: at {:?}, {}",
            repo.replication_bookmark().await,
            subscription_row(follower).await
        );
    }
}

/// State and message of the only subscription, for a failure.
async fn subscription_row(follower: &ShamirDb) -> String {
    let table = follower.system_store().subscriptions_table().await.unwrap();
    let refs = shamir_db::types::common::new_map();
    let ctx = table
        .info_store_read_view()
        .filter_context(&refs)
        .await
        .unwrap();
    let query = shamir_db::query::read::ReadQuery::new("subscriptions");
    let rows = table.read(&query, &ctx).await.unwrap().records;
    let row = rows[0].as_value().into_owned();
    let member = |name| row.get(name).and_then(|value| value.as_str());
    format!(
        "subscription {:?}: {:?}",
        member("state"),
        member("status_message")
    )
}

async fn source_holds(source: &ShamirDb) -> Vec<SeedHold> {
    let repo = source.get_db("app").unwrap().get_repo("main").unwrap();
    let info = repo.tx_info_store().await.unwrap();
    SeedHold::list(&info).await.unwrap()
}

async fn row_count(db: &ShamirDb, table: &str) -> usize {
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let table = repo.get_table(table).await.unwrap();
    let stream = table.list_stream(16);
    futures_util::pin_mut!(stream);
    let mut count = 0;
    while let Some(batch) = stream.next().await {
        count += batch.expect("list table rows").len();
    }
    count
}

/// Read the committed `(id, v)` rows of `app/main.items` through the typed
/// query builder, sorted by `id`. Rows come back keyed by this db's field ids.
async fn committed_rows(db: &ShamirDb) -> Vec<(String, i64)> {
    let mut batch = Batch::new();
    let handle = batch
        .try_query("rows", Query::from("items"))
        .expect("query registers");
    let response = db.execute("app", &batch.build()).await.unwrap();
    let result = response.result(&handle).expect("rows result");
    assert!(!result.skipped);
    assert!(result.corrupt_records.is_empty(), "{result:?}");
    let (resolver, _) = field_scope(db, "app", "main", &["id", "v"]).await;
    let id = resolver.field("id").expect("id interned");
    let v = resolver.field("v").expect("v interned");
    let mut rows: Vec<_> = result
        .records
        .iter()
        .map(|record| {
            let QueryRecord::Full(DVal::Map(map), _) = record else {
                panic!("expected an id-keyed row, got {record:?}");
            };
            match (map.get(&id), map.get(&v)) {
                (Some(DVal::String(key)), Some(DVal::Int(value))) => (key.to_string(), *value),
                other => panic!("unexpected row cells: {other:?}"),
            }
        })
        .collect();
    rows.sort();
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
    guard: &FlakeGuard,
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
    source.execute("app", &batch.build()).await.unwrap();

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
    // The export left one hold, named by the digest the replica trusts.
    let holds = source_holds(&source).await;
    assert_eq!(holds.len(), 1, "{holds:?}");
    assert_eq!(holds[0].id, hash);
    assert_eq!(holds[0].floor, manifest.version + 1);

    guard.mark(format!("seed exported at v{}", manifest.version));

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
        guard.mark(format!(
            "pressure cycle {cycle}: sealed {sealed_retained}, cap {cap}"
        ));
    }

    // Recorded after the final cycle: the sealed retained WAL exceeded the cap
    // before each drain, yet the hold keeps the gap at or below the bookmark.
    let overflow_final = repo.wal_retention_metrics()[2];
    assert!(
        overflow_final > overflow_baseline,
        "fixture precondition: retention overflow events must increase \
         (before {overflow_baseline}, after {overflow_final})"
    );
    let clean_horizon = repo.clean_horizon().await.unwrap();
    let gap = repo.certified_gap_interval().await.unwrap();
    let source_version = repo.current_commit_version().await.unwrap();
    assert!(
        gap.is_none_or(|(_, through)| through <= parked_bookmark),
        "a gap was certified above the held bookmark {parked_bookmark}: {gap:?}"
    );
    let bulk_rows = 2 * u64::try_from(rows_per_cycle).expect("row count fits u64");

    drop(release); // release the parked installer
    let receipt: SeedReceipt = installer
        .await
        .expect("installer task must not panic while parked")
        .expect("parked install must complete after release");
    assert_eq!(receipt.source_version, parked_bookmark);
    guard.mark("seed installed");
    drop(repo);
    drop(source);

    InstallPhase {
        receipt,
        overflow_baseline,
        overflow_final,
        clean_horizon,
        gap,
        source_version,
        bulk_rows,
    }
}

/// PHASE 2: under a NEW runtime (the install phase's runtime was dropped
/// entirely, releasing its Fjall locks with its background tasks), reopen
/// the source and the freshly installed destination and drive the real
/// resume + convergence path.
async fn resume_phase(
    source_root: &Path,
    follower_root: &Path,
    phase: &InstallPhase,
    guard: &FlakeGuard,
) {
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

    // One more committed write after the restart: the follower's catch-up then
    // ends at the settled head.
    write_rows(&source, 2, 1).await;
    let source_version = source
        .get_db("app")
        .unwrap()
        .get_repo("main")
        .unwrap()
        .current_commit_version()
        .await
        .unwrap();
    assert!(source_version > phase.source_version);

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
    let supervisor = SubscriptionSupervisor::new(follower.clone(), factory, "follower-seed")
        .with_poll_wait_ms(50);

    // Real admin Resume path (Manage(Root): executed as Actor::System).
    let mut resume = Batch::new();
    resume.op(
        "resume",
        alter_subscription("sub")
            .resume()
            .build()
            .expect("resume op builds"),
    );
    follower
        .execute("app", &resume.build())
        .await
        .unwrap_or_else(|error| {
            panic!(
                "a seed installed to bookmark {bookmark} must stay resumable \
                 (overflow events {} -> {}, clean horizon J = {}, certified gap = {:?}): \
                 {error:?}",
                phase.overflow_baseline, phase.overflow_final, phase.clean_horizon, phase.gap,
            )
        });

    supervisor.reconcile().await;

    // Handshake: the resumed follower's next pull is requested from the
    // durable bookmark+1 — observed through the wrapped real source.
    wait_for_pull_beyond(&progress, bookmark).await;

    // STRICT postcondition: the follower's committed data as well as its
    // bookmark match the source's committed state. The pull from above the head
    // follows the end of the last apply, so its rows are published.
    wait_until_bookmark_covers(&follower, source_version, guard).await;
    wait_for_pull_beyond(&progress, source_version).await;
    guard.mark("pull from above the head");
    let source_rows = committed_rows(&source).await;
    assert_eq!(source_rows.len(), 3, "{source_rows:?}");
    assert_eq!(
        committed_rows(&follower).await,
        source_rows,
        "resumed follower's committed rows must equal the source's rows"
    );
    assert_eq!(
        u64::try_from(row_count(&follower, "bulk").await).unwrap(),
        phase.bulk_rows
    );

    // That pull ends the first load: the follower's hold is released. The
    // export's stays for followers not seen yet.
    tokio::time::timeout(Duration::from_secs(30), async {
        while source_holds(&source)
            .await
            .iter()
            .any(|hold| hold.follower.is_some())
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the follower's hold must be released once it reaches the head");
    let holds = source_holds(&source).await;
    assert_eq!(holds.len(), 1, "{holds:?}");
    assert_eq!(holds[0].id, receipt.artifact_digest);

    // Stop and join the supervisor before the test exits.
    supervisor.begin_stop();
    supervisor.stop_all().await;
}

/// Export a seed at version B, PARK the real installer after its first
/// genuinely imported/flushed row, then put the source under retention pressure
/// through ordinary commits and explicit production drains WHILE the install is
/// incomplete. The finished seed must still resume through the real admin
/// Resume path and the follower must converge.
#[test]
fn delayed_seed_resume_survives_a_source_retention_advance() {
    let guard = FlakeGuard::new("delayed_seed_resume_survives_a_source_retention_advance");
    // Before any repository opens: it captures the value. nextest runs every
    // test in its own process.
    std::env::set_var("SHAMIR_WAL_SEGMENT_MAX_BYTES", SEGMENT_BYTES.to_string());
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
            &guard,
        ));
        drop(rt);
        phase
    };

    runtime().block_on(resume_phase(&source_root, &follower_root, &phase, &guard));
}

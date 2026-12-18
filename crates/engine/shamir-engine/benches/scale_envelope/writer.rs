//! Paced, capped concurrent writer and the DDL-window stall tracker for the
//! SCALE-ENVELOPE-1M bench.
//!
//! Pacing: the writer sleeps `interval` between single-row inserts (env
//! `SHAMIR_SCALE_ENVELOPE_WRITE_INTERVAL_MS`, default 8 ms) and stops issuing
//! writes after `max_rows` SUCCESSFUL writes for the phase (env
//! `SHAMIR_SCALE_ENVELOPE_WRITER_MAX_ROWS`, default 2000) — the DDL then
//! continues without further writer load. IDs come from ONE shared monotonic
//! sequence across all writer phases (globally unique per fixture); there is
//! no duplicate/retry loop: the first insert error terminates the writer with
//! `Err`.
//!
//! Stall accounting: for EVERY write ATTEMPT the issue time is captured. On
//! SUCCESSFUL completion the latency is a stall sample iff the attempt
//! interval [issued, completed] INTERSECTS the recorded DDL window —
//! including attempts completing after the DDL ended and attempts issued
//! before it began. Successful completions INSIDE the window are counted
//! separately (`window_ok`): the phase needs at least one for `status=ok`.

//! The BATCH loader routes for the SCALE-ENVELOPE-1M bench (`writer.rs`
//! also hosts the loader's chunk executor because both are "rows into the
//! fixture" code and the folder/file line caps forbid a new file): the
//! bench-only always-allow `AccessGate`, the `BatchResolver` over the
//! fixture's `RepoInstance` (public `RepoInstance::core()`), the
//! builder-typed 1000-row batch requests (NO hand-built JSON), and the
//! per-chunk executor selecting the production batch execute route
//! (`batch`) or the interactive-transaction route (`batch_tx`, one
//! transaction per 1000 rows). The `table` loader never touches this code.

use shamir_engine::query::batch::{
    commit_interactive_tx, execute_batch as execute_batch_route, execute_in_open_tx,
    open_interactive_tx, AccessGate, Authorized, BatchLimits, BatchRequest, BatchResolver,
    TableResolver,
};
use shamir_engine::repo::RepoInstance;
use shamir_engine::tx::IsolationLevel;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::write::{self, doc};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::FieldId;
use shamir_types::access::{AccessError, Action, Actor, ResourcePath};

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant as StdInstant};

use shamir_engine::table::TableManager;
use tokio::sync::oneshot;

use super::fixture::{key_ids, row};
use super::model::{env_u64, DEFAULT_WRITER_MAX_ROWS, DEFAULT_WRITE_INTERVAL_MS};

/// Writer pacing configuration (parsed from env once, shared by phases).
#[derive(Clone)]
pub struct WriterPace {
    pub interval_ms: u64,
    pub interval: Duration,
    pub max_rows: u64,
}

pub fn pace_from_env() -> WriterPace {
    let interval_ms = env_u64(
        "SHAMIR_SCALE_ENVELOPE_WRITE_INTERVAL_MS",
        DEFAULT_WRITE_INTERVAL_MS,
    )
    .max(1);
    WriterPace {
        interval_ms,
        interval: Duration::from_millis(interval_ms),
        max_rows: env_u64(
            "SHAMIR_SCALE_ENVELOPE_WRITER_MAX_ROWS",
            DEFAULT_WRITER_MAX_ROWS,
        ),
    }
}

/// Writer accounting for one DDL phase.
///
/// `total_ok` = ALL successful commits (reported as `writer_total_rows`).
/// `window_ok` = successful commits whose COMPLETION fell inside the DDL
/// window (reported as `writer_rows`). `overlap_ok`/`overlap_stall_ns`
/// update on every successful write whose attempt interval intersects the
/// DDL window — completions after the window closed still count when the
/// attempt was issued before the window ended.
pub struct OverlapTracker {
    total_ok: AtomicU64,
    window_ok: AtomicU64,
    overlap_ok: AtomicU64,
    overlap_stall_ns: AtomicU64,
    /// `(window_start, window_end)`; `end` is `None` while the DDL is
    /// still in flight (unbounded end = any attempt may still overlap).
    window: Mutex<Option<(Option<StdInstant>, Option<StdInstant>)>>,
}

impl OverlapTracker {
    pub fn new() -> Self {
        Self {
            total_ok: AtomicU64::new(0),
            window_ok: AtomicU64::new(0),
            overlap_ok: AtomicU64::new(0),
            overlap_stall_ns: AtomicU64::new(0),
            window: Mutex::new(None),
        }
    }

    /// Open the DDL window immediately before the DDL future is first polled.
    pub fn open_window(&self, start: StdInstant) {
        *self.window.lock().unwrap() = Some((Some(start), None));
    }

    /// Close the DDL window after the DDL resolved or timed out.
    pub fn close_window(&self, end: StdInstant) {
        if let Some(w) = &mut *self.window.lock().unwrap() {
            w.1 = Some(end);
        }
    }

    fn on_success(&self, issued: StdInstant, latency: Duration) {
        let completed = StdInstant::now();
        self.total_ok.fetch_add(1, Ordering::Relaxed);
        let guard = self.window.lock().unwrap();
        if let Some((start, end)) = *guard {
            let completed_after_start = start.is_none_or(|s| completed >= s);
            // While the window is open the end is unbounded: any completed
            // attempt overlaps (it was issued before "now", the DDL is still
            // running). After close, the attempt must have been issued
            // before the window ended.
            let issued_before_end = end.is_none_or(|e| issued <= e);
            if completed_after_start && issued_before_end {
                self.overlap_ok.fetch_add(1, Ordering::Relaxed);
                self.overlap_stall_ns
                    .fetch_max(latency.as_nanos() as u64, Ordering::Relaxed);
                if end.is_none_or(|e| completed <= e) {
                    self.window_ok.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    pub fn total(&self) -> u64 {
        self.total_ok.load(Ordering::Relaxed)
    }
    pub fn window_completions(&self) -> u64 {
        self.window_ok.load(Ordering::Relaxed)
    }
    pub fn overlap(&self) -> u64 {
        self.overlap_ok.load(Ordering::Relaxed)
    }
    pub fn stall_ms(&self) -> f64 {
        self.overlap_stall_ns.load(Ordering::Relaxed) as f64 / 1e6
    }
}

/// Concurrent writer: paced, capped single-row inserts until `stop`, the cap,
/// or the first insert error; signals `ready` after the first success.
/// Returns `Err` on the first insert error (storage may be mutated — the
/// caller must discard the fixture).
pub async fn run_writer(
    mgr: TableManager,
    stop: Arc<AtomicBool>,
    tracker: Arc<OverlapTracker>,
    id_seq: Arc<AtomicU64>,
    pace: WriterPace,
    ready: Option<oneshot::Sender<()>>,
) -> Result<(), String> {
    let [id_key, city_key, title_key, qty_key, vec_key] = key_ids(&mgr).await;
    let mut ready = ready;
    while !stop.load(Ordering::Relaxed) {
        // Cap reached: stop issuing writes; the DDL continues undisturbed.
        if tracker.total() >= pace.max_rows {
            break;
        }
        let base = id_seq.fetch_add(1, Ordering::Relaxed);
        let issued = StdInstant::now();
        match mgr
            .insert(&row(base, id_key, city_key, title_key, qty_key, vec_key))
            .await
        {
            Ok(_) => {
                tracker.on_success(issued, issued.elapsed());
                if let Some(tx) = ready.take() {
                    let _ = tx.send(());
                }
            }
            Err(e) => return Err(format!("writer insert failed at id={base}: {e}")),
        }
        tokio::time::sleep(pace.interval).await;
    }
    Ok(())
}

/// Bench-only always-allow [`AccessGate`]: the batch loaders measure the
/// production EXECUTION route, not the authorization seam (the server's own
/// policy gate sits above `execute_batch`); the bypass is an explicit, named
/// choice, mirroring `benches/query_writes` fixtures.
struct BenchAllowAll;

#[async_trait::async_trait]
impl AccessGate for BenchAllowAll {
    async fn check(
        &self,
        _actor: &Actor,
        _path: &ResourcePath,
        _action: Action,
    ) -> Result<(), AccessError> {
        Ok(())
    }
}

/// [`BatchResolver`] over a clone of the fixture's `RepoInstance` — the same
/// public trait the production `DbTableResolver` implements (the server's
/// `ShamirDb` resolver lives in another crate and is not reachable from this
/// bench; the trait methods here resolve the SAME table/repo the server
/// resolver would: `get_table` and the public `RepoInstance::core()`).
pub struct BenchResolver {
    pub repo: RepoInstance,
}

#[async_trait::async_trait]
impl TableResolver for BenchResolver {
    async fn resolve(
        &self,
        table_ref: &shamir_engine::query::TableRef,
    ) -> shamir_storage::error::DbResult<TableManager> {
        self.repo.get_table(&table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for BenchResolver {
    async fn resolve_repo(
        &self,
        _repo_name: &str,
    ) -> shamir_storage::error::DbResult<shamir_engine::tx::RepoCore> {
        Ok(self.repo.core().clone())
    }
}

/// Explicit dictionary scope lowered from the fixture's real interner ids
/// (`fixture::key_ids`): the fluent insert's textual keys resolve through it.
async fn dict_scope(resolver: &BenchResolver) -> Result<Rc<dyn FieldResolver>, String> {
    let mgr = resolver
        .repo
        .get_table(super::model::TABLE)
        .await
        .map_err(|e| format!("table {e}"))?;
    let [id_key, city_key, title_key, qty_key, vec_key] = key_ids(&mgr).await;
    let mut dict = LocalFieldDictionary::new();
    for (name, key) in [
        ("id", id_key),
        ("city", city_key),
        ("title", title_key),
        ("qty", qty_key),
        ("vec", vec_key),
    ] {
        let id = FieldId::new(key).ok_or_else(|| format!("field {name}: invalid id {key}"))?;
        dict.touch(name, id)
            .map_err(|e| format!("dict {name}: {e}"))?;
    }
    Ok(Rc::new(dict))
}

/// One builder-typed batch request with the loader's 1000-row chunk (rows
/// `start..end`, SAME row shape as the table loader: id/city/title/qty/vec).
/// NO hand-built JSON: the `shamir-query-builder` `Batch`/`insert`/`doc`
/// builders produce the typed ops, with the textual doc keys lowered through
/// the caller-provided dictionary `scope`. One insert OP per chunk.
fn batch_request(start: u64, end: u64, scope: &dyn FieldResolver) -> Result<BatchRequest, String> {
    let mut b = Batch::new();
    b.id(start);
    // One insert op with `end - start` record values; a generous cooperative
    // wall-clock budget (the loader phase has its own external absolute
    // deadline; the default 30 s budget could clip a slow chunk).
    let mut op = write::insert(super::model::TABLE);
    for i in start..end {
        let embedding = FilterValue::Array(
            (0..super::model::VECTOR_DIM)
                .map(|d| FilterValue::Float((i as f64 + f64::from(d)).sin()))
                .collect(),
        );
        let d = doc()
            .set("id", i as i64)
            .map_err(|e| format!("doc id {e}"))?
            .set("city", format!("city{}", i % 100))
            .map_err(|e| format!("doc city {e}"))?
            .set("title", format!("document about topic {}", i % 1000))
            .map_err(|e| format!("doc title {e}"))?
            .set("qty", (i % 1000) as i64)
            .map_err(|e| format!("doc qty {e}"))?
            .set("vec", embedding)
            .map_err(|e| format!("doc vec {e}"))?;
        op = op.row(d);
    }
    let _ = b
        .try_insert("load", op, scope)
        .map_err(|e| format!("insert {e}"))?;
    b.limits(BatchLimits {
        max_execution_time_secs: 3600,
        ..BatchLimits::default()
    });
    Ok(b.build())
}

/// Execute ONE chunk through the selected loader route, awaiting the full
/// response before the next chunk. `batch`: the production batch execute
/// route (`Authorized` token via the always-allow gate + `execute_batch` —
/// the engine seam under `DbRequest::Execute` → `execute_with_rid` →
/// `execute_with_policy_and_repo_observer_and_cancel`). `batch_tx`: the SAME
/// chunk inside ONE interactive transaction (`open_interactive_tx` at
/// `IsolationLevel::Snapshot` → `execute_in_open_tx` →
/// `commit_interactive_tx` — the engine seam under the server's
/// `TxBegin/TxExecute/TxCommit` route); on any execute error the `TxContext`
/// is dropped = interactive-transaction rollback. ONE batch / ONE
/// transaction per 1000 rows.
pub async fn insert_chunk(resolver: &BenchResolver, start: u64, end: u64) -> Result<(), String> {
    let scope = dict_scope(resolver).await?;
    let request = batch_request(start, end, scope.as_ref())?;
    match super::model::loader() {
        super::model::Loader::Batch => {
            let auth =
                Authorized::authorize(&request, Actor::System, "scale_envelope", &BenchAllowAll)
                    .await
                    .map_err(|e| format!("authorize {e}"))?;
            let _resp = execute_batch_route(auth, resolver, None, None)
                .await
                .map_err(|e| format!("execute_batch {e}"))?;
            Ok(())
        }
        super::model::Loader::BatchTx => {
            let core = resolver.repo.core();
            let (mut tx, _guard) = open_interactive_tx(core, IsolationLevel::Snapshot)
                .await
                .map_err(|e| format!("tx_begin {e}"))?;
            let auth =
                Authorized::authorize(&request, Actor::System, "scale_envelope", &BenchAllowAll)
                    .await
                    .map_err(|e| format!("authorize {e}"))?;
            let _resp = execute_in_open_tx(auth, resolver, None, None, &mut tx)
                .await
                .map_err(|e| {
                    // Drop of the TxContext rolls the open transaction back.
                    format!("tx_execute {e}")
                })?;
            commit_interactive_tx(core, tx)
                .await
                .map_err(|e| format!("tx_commit {e}"))?;
            Ok(())
        }
        super::model::Loader::Table => unreachable!("table loader never chunks"),
    }
}

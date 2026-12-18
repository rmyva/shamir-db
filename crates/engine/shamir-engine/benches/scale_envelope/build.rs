//! Index-build phases for the SCALE-ENVELOPE-1M bench: the DDL dispatch per
//! family token, the expected post-reopen registry contract, and the
//! deadline-bounded `build_family` driver with its paced/capped concurrent
//! writer.
//!
//! ONE absolute deadline per phase covers EVERY await: `get_table`, writer
//! readiness, the post-readiness cardinality sample, the DDL, and the writer
//! stop/join. There is NO post-deadline reap wait: a writer that has not
//! finished by the deadline is aborted (nonblocking, never claimed
//! "stopped") and the phase is `timeout`. Any writer insert error,
//! readiness-channel closure/timeout, panic/JoinError, or join timeout makes
//! the phase failed/timeout — never `ok` — and poisons the fixture. `rows`
//! is the cardinality sampled at DDL start AFTER writer readiness (warm-up
//! writes included, never the stale load N); the vector cutoff uses that
//! exact count. `status=ok` requires at least one successful write
//! completion INSIDE the DDL window; zero gives `status=no_stall_sample`,
//! a failed measurement whose BUILD nevertheless succeeded (fixture stays
//! valid; `BuildOutcome::NoStallSample`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant as StdInstant};

use shamir_engine::repo::RepoInstance;
use shamir_engine::table::table_manager::TableManager;
use shamir_index::kind::IndexKind;
use shamir_index::IndexState;
use shamir_query_types::admin::types::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_types::core::interner::TouchInd;
use tokio::sync::oneshot;
use tokio::time::timeout_at;
// Deadlines use Tokio's `Instant` (required by `timeout_at`); StdInstant = std.
use tokio::time::Instant;

use super::fixture::current_rows;
use super::model::{rec_zero, PhaseRecord, Run, TABLE, VECTOR_DIM, VECTOR_MAX_ROWS};
use super::writer::{run_writer, OverlapTracker, WriterPace};

/// Build-level outcome, distinct from the reported measurement status:
/// `Failed` poisons the fixture (dependent phases skip); `NoStallSample`
/// fails the measurement (nonzero exit) but NOT the build.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BuildOutcome {
    Ok,
    NoStallSample,
    Skipped,
    Failed,
}

async fn create_op(mgr: &TableManager, name: &str, field: &str) -> CreateIndexOp {
    let interner = mgr.interner_for_test().get().await.unwrap();
    let key = match interner.touch_ind(field).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    };
    let fid = FieldId::new(key.id()).expect("interner ids are nonzero");
    let path = IdPath::new(vec![fid]).expect("paths are nonempty");
    CreateIndexOp {
        create_index: name.into(),
        table: TABLE.into(),
        fields: vec![path],
        unique: false,
        sorted: false,
        repo: "scale_envelope".into(),
        index_type: None,
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

fn op_with(mut op: CreateIndexOp, edit: impl FnOnce(&mut CreateIndexOp)) -> CreateIndexOp {
    edit(&mut op);
    op
}

/// How one family is built. Production `create_index_v2` only dispatches the
/// `btree` type to `create_index`/`create_unique_index` and never inspects
/// `op.sorted`, so the base families call the dedicated public methods
/// directly; only index2 (fts/functional/vector) goes through `create_index_v2`.
pub enum BuildKind {
    Regular(&'static str, &'static [&'static str]),
    Unique(&'static str, &'static [&'static str]),
    Sorted(&'static str, &'static [&'static str]),
    Index2(Box<CreateIndexOp>),
}

/// The concrete DDL for a family token (fts/functional/vector configs).
pub async fn build_for(mgr: &TableManager, family: &str) -> BuildKind {
    match family {
        "regular" => BuildKind::Regular("by_city", &["city"]),
        "unique" => BuildKind::Unique("by_id", &["id"]),
        "sorted" => BuildKind::Sorted("by_qty_sorted", &["qty"]),
        "fts" => BuildKind::Index2(Box::new(op_with(
            create_op(mgr, "title_fts", "title").await,
            |o| {
                o.index_type = Some("fts".into());
            },
        ))),
        "functional" => BuildKind::Index2(Box::new(op_with(
            create_op(mgr, "city_lower", "city").await,
            |o| {
                o.index_type = Some("functional".into());
                o.functional_op = Some("lower".into());
            },
        ))),
        "vector" => BuildKind::Index2(Box::new(op_with(
            create_op(mgr, "vec_ann", "vec").await,
            |o| {
                o.index_type = Some("vector".into());
                o.vector_dim = Some(VECTOR_DIM);
                o.vector_metric = Some("cosine".into());
            },
        ))),
        _ => unreachable!("unknown family token"),
    }
}

/// Expected post-reopen registry entry per family token: name/kind must
/// match AND the state must be `Ready` (a `Failed`/`Building` restore fails).
pub fn expect_ready(desc: &shamir_index::model::descriptor::IndexDescriptor, family: &str) -> bool {
    let kind_ok = match family {
        "fts" => matches!(desc.kind, IndexKind::Fts { .. }) && desc.name == "title_fts",
        "functional" => matches!(desc.kind, IndexKind::Functional(_)) && desc.name == "city_lower",
        "vector" => matches!(desc.kind, IndexKind::Vector(_)) && desc.name == "vec_ann",
        _ => false,
    };
    kind_ok && desc.state == IndexState::Ready
}

/// Registry index name per family token (for precise error reporting).
pub fn index_name(family: &str) -> &'static str {
    match family {
        "regular" => "by_city",
        "unique" => "by_id",
        "sorted" => "by_qty_sorted",
        "fts" => "title_fts",
        "functional" => "city_lower",
        "vector" => "vec_ann",
        _ => "-",
    }
}

/// Create one configured index on a table WITHOUT a concurrent writer
/// (indexed mode's empty-table `create_index_empty:<cfg>`, and the scaling
/// mode's post-quiesce `scaling_create_index_*:<n>` DDL phases). NO stall
/// measurement (`writer_rows=0`, `stall_max_ms=0`): the normal
/// `build_family` requires writer readiness and an in-window stall sample
/// and would not work correctly (or meaningfully) here. Real DDL, real
/// timing; `rows` is the phase's starting cardinality (0 when empty). The
/// ONE absolute `deadline` is shared with the caller's phase. The measured
/// window is the DDL ITSELF only: the timer starts at the ACTUAL DDL call
/// (after `get_table` and the build dispatch), not at phase entry. Returns
/// `Some(elapsed_ms)` (fractional) iff the DDL succeeded (`status=ok`);
/// failure/timeout (None) poisons the fixture (dependent phases skip).
pub async fn build_index_empty(
    run: &mut Run,
    repo: &RepoInstance,
    phase: &str,
    family: &str,
    rows: u64,
    deadline: Instant,
) -> Option<f64> {
    let mgr = match timeout_at(deadline, repo.get_table(TABLE)).await {
        Ok(Ok(m)) => m,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} family={family} error=get_table {e}");
            rec_zero(run, phase, family, "error", "get_table_failed");
            return None;
        }
        Err(_) => {
            rec_zero(run, phase, family, "timeout", "get_table_timeout");
            return None;
        }
    };
    let build = build_for(&mgr, family).await;
    let started = StdInstant::now();
    let outcome = timeout_at(deadline, async move {
        match build {
            BuildKind::Regular(name, fields) => mgr.create_index(name, fields).await,
            BuildKind::Unique(name, fields) => mgr.create_unique_index(name, fields).await,
            BuildKind::Sorted(name, fields) => mgr.create_sorted_index(name, fields).await,
            BuildKind::Index2(op) => mgr.create_index_v2(&op).await,
        }
    })
    .await;
    let elapsed = started.elapsed();
    let (status, reason) = match outcome {
        Ok(Ok(())) => ("ok", "-"),
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} family={family} error={e}");
            ("error", "ddl_failed")
        }
        Err(_) => ("timeout", "ddl_timeout"),
    };
    run.record(PhaseRecord {
        phase,
        family,
        status,
        rows,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
    if status == "ok" {
        Some(elapsed.as_secs_f64() * 1e3)
    } else {
        None
    }
}

/// Stop the writer and join it, bounded by the phase's ONE absolute
/// deadline. No post-deadline reap: on deadline expiry the task is aborted
/// (nonblocking; we never claim it was "stopped") and the phase result is
/// `timeout`. Any insert error / panic poisons the fixture.
async fn stop_writer(
    deadline: Instant,
    stop: Arc<AtomicBool>,
    writer: &mut tokio::task::JoinHandle<Result<(), String>>,
) -> Result<(), (&'static str, &'static str)> {
    stop.store(true, Ordering::Relaxed);
    match timeout_at(deadline, &mut *writer).await {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(e))) => {
            println!("SCALE_ERROR error=writer_insert_error detail={e}");
            Err(("error", "writer_insert_error"))
        }
        Ok(Err(e)) => {
            println!("SCALE_ERROR error=writer_panic detail={e}");
            Err(("error", "writer_panic"))
        }
        Err(_) => {
            // Single deadline exhausted: abort nonblocking, mark timeout,
            // do NOT wait for (or claim) a reap.
            writer.abort();
            Err(("timeout", "writer_join_timeout"))
        }
    }
}

/// Build one index family under ONE absolute deadline. Returns the
/// build-level outcome; the machine-readable phase line is printed here.
pub async fn build_family(
    run: &mut Run,
    repo: &RepoInstance,
    phase: &str,
    family: &str,
    build: Option<&str>,
    id_seq: Arc<AtomicU64>,
    pace: WriterPace,
) -> BuildOutcome {
    let deadline = Instant::now() + super::model::phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let mgr = match timeout_at(deadline, repo.get_table(TABLE)).await {
        Ok(Ok(m)) => m,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} family={family} error=get_table {e}");
            rec_zero(run, phase, family, "error", "get_table_failed");
            return BuildOutcome::Failed;
        }
        Err(_) => {
            rec_zero(run, phase, family, "timeout", "get_table_timeout");
            return BuildOutcome::Failed;
        }
    };
    let tracker = Arc::new(OverlapTracker::new());
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = oneshot::channel();
    let mut writer = tokio::spawn(run_writer(
        mgr.clone(),
        Arc::clone(&stop),
        Arc::clone(&tracker),
        Arc::clone(&id_seq),
        pace.clone(),
        Some(ready_tx),
    ));
    // Writer-ready wait under the SAME absolute deadline. Channel closure
    // (writer died before its first success) is a failure, never readiness.
    let ready = timeout_at(deadline, ready_rx).await;
    let writer_active = matches!(ready, Ok(Ok(())));
    if !writer_active {
        let reason = match ready {
            Ok(Err(_)) => "writer_ready_channel_closed",
            _ => "writer_ready_timeout",
        };
        println!(
            "SCALE_ERROR phase={phase} family={family} error={reason} \
             note=writer never signalled readiness"
        );
        let _ = stop_writer(deadline, Arc::clone(&stop), &mut writer).await;
        rec_zero(run, phase, family, "error", reason);
        return BuildOutcome::Failed;
    }
    // Cardinality sampled AT DDL START, after writer readiness (warm-up
    // writes completed before this count are accounted: the count includes
    // them; nothing escapes). The vector cutoff family condition uses the
    // actual family token `vector` and this exact count.
    let rows = match timeout_at(deadline, current_rows(&mgr)).await {
        Ok(Ok(n)) => n,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} family={family} error={e}");
            let _ = stop_writer(deadline, Arc::clone(&stop), &mut writer).await;
            rec_zero(run, phase, family, "error", "cardinality_read_failed");
            return BuildOutcome::Failed;
        }
        Err(_) => {
            let _ = stop_writer(deadline, Arc::clone(&stop), &mut writer).await;
            rec_zero(run, phase, family, "timeout", "cardinality_read_timeout");
            return BuildOutcome::Failed;
        }
    };
    let build = match build {
        Some(f) => build_for(&mgr, f).await,
        None => {
            let _ = stop_writer(deadline, Arc::clone(&stop), &mut writer).await;
            rec_zero(run, phase, family, "error", "no_build_for_family");
            return BuildOutcome::Failed;
        }
    };
    if family == "vector" && rows > VECTOR_MAX_ROWS {
        println!(
            "SCALE_NOTE phase={phase} family={family} dim={VECTOR_DIM} \
             cutoff_rows={VECTOR_MAX_ROWS} current_rows={rows} note=vector_rows_cutoff"
        );
        let writer_clean = stop_writer(deadline, Arc::clone(&stop), &mut writer).await;
        return match writer_clean {
            Ok(()) => {
                run.record(PhaseRecord {
                    phase,
                    family,
                    status: "skipped",
                    rows,
                    writer_rows: 0,
                    writer_total_rows: tracker.total(),
                    elapsed: StdDuration::ZERO,
                    rows_per_sec: 0.0,
                    stall_max_ms: 0.0,
                    reason: "rows_above_vector_envelope",
                });
                BuildOutcome::Skipped
            }
            Err((status, reason)) => {
                rec_zero(run, phase, family, status, reason);
                BuildOutcome::Failed
            }
        };
    }
    // The DDL window opens immediately before the DDL future is polled and
    // closes after it resolves or times out.
    tracker.open_window(StdInstant::now());
    let ddl_started = StdInstant::now();
    let outcome = timeout_at(deadline, async {
        match &build {
            BuildKind::Regular(name, fields) => mgr.create_index(name, fields).await,
            BuildKind::Unique(name, fields) => mgr.create_unique_index(name, fields).await,
            BuildKind::Sorted(name, fields) => mgr.create_sorted_index(name, fields).await,
            BuildKind::Index2(op) => mgr.create_index_v2(op).await,
        }
    })
    .await;
    tracker.close_window(StdInstant::now());
    let ddl_elapsed = ddl_started.elapsed();
    // Writer stop + join under the SAME absolute deadline (no fresh wait).
    let writer_result = stop_writer(deadline, Arc::clone(&stop), &mut writer).await;

    let mut status = match outcome {
        Ok(Ok(())) => "ok",
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} family={family} error={e}");
            "error"
        }
        Err(_) => "timeout",
    };
    let mut reason = "-";
    if let Err((st, r)) = writer_result {
        if status == "ok" {
            status = st;
        }
        reason = r;
    }
    if status == "ok" && tracker.overlap() == 0 {
        // No successful completion INSIDE the DDL window: not a stall
        // measurement. Failed measurement, but a successful BUILD — the
        // fixture stays valid for dependent phases.
        status = "no_stall_sample";
        println!(
            "SCALE_NOTE phase={phase} family={family} \
             note=no_overlapping_successful_write overlap_ok={} \
             writer_total_rows={}",
            tracker.overlap(),
            tracker.total(),
        );
    }
    run.record(PhaseRecord {
        phase,
        family,
        status,
        rows,
        writer_rows: tracker.window_completions(),
        writer_total_rows: tracker.total(),
        elapsed: ddl_elapsed,
        rows_per_sec: 0.0,
        stall_max_ms: tracker.stall_ms(),
        reason,
    });
    match status {
        "ok" => BuildOutcome::Ok,
        "no_stall_sample" => BuildOutcome::NoStallSample,
        _ => BuildOutcome::Failed,
    }
}

//! Split out of `tests/crash_recovery.rs` (layout sweep Q2); bodies moved verbatim,
//! root harness items reached via `super::`.

use shamir_query_types::read::{FieldId, IdPath};

use futures::StreamExt;

use super::*;

// ---------------------------------------------------------------------------
// VR-4 (#426) Phase 5d durability — variant A crash-seam `phase5d_delta`.
//
// Proves the durable vector delta chunk, appended PRE-publish by
// `apply_vector_delta_phase`, survives a crash at the seam (AFTER the
// `Store::set` that wrote the chunk, BEFORE `version_guard.commit()`) and
// is replayed by `restore_on_open::replay_delta` on the next open → the
// vector is searchable after restart. This closes the W-2 window the design
// flagged: before #426 the delta chunk was appended POST-publish, so a
// crash between ack and the append lost the vector mutation permanently
// (the live graph died with the process; no durable echo).
//
// Two scenarios:
//   1. `phase5d_delta` (POST-delta-append, PRE-publish): the delta chunk is
//      durable → restart sees the vector via snapshot+delta replay.
//   2. `phase5c` (PRE-delta-append, the existing seam just before Phase 5d
//      delta): the delta chunk was NEVER written → restart does NOT see the
//      vector in the HNSW graph (the data record IS present via WAL replay,
//      but the vector projection is absent). This is the acceptable
//      pre-publish crash: the tx is not acked, recovery does not replay
//      vectors, so the vector is simply not materialized. Symmetric control.
// ---------------------------------------------------------------------------

/// Env sentinel: when present the child runs the Phase 5d vector scenario.
const CHILD_SENTINEL_VEC: &str = "SHAMIR_TEST_CRASH_CHILD_VEC";

/// Vector-indexed table for the Phase 5d scenario. Separate from `TABLE`
/// (`docs`) so the vector child's `create_index_v2` does not collide with
/// the FTS index the other scenarios create on `docs`.
const TABLE_VEC: &str = "vecs";

fn vector_index_op(emb_id: u64) -> CreateIndexOp {
    let embedding = FieldId::new(emb_id).expect("nonzero field id");
    let path = IdPath::new(vec![embedding]).expect("nonempty field path");
    CreateIndexOp {
        create_index: "vec_idx".into(),
        table: TABLE_VEC.into(),
        fields: vec![path],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("vector".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: Some(3),
        vector_metric: Some("cosine".into()),
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

fn vec_record(emb_key_id: u64, vec: &[f64]) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(
        InternerKey::new(emb_key_id),
        InnerValue::List(vec.iter().map(|f| InnerValue::F64(*f)).collect()),
    );
    InnerValue::Map(m)
}

/// Open a repo for the Phase 5d scenario. Adds the vector table alongside
/// the FTS tables so the shared `open_repo` table-set is a superset.
async fn open_repo_vec(path: &Path) -> RepoInstance {
    let open = || {
        RepoInstance::from_factory(
            REPO_NAME.into(),
            BoxRepoFactory::fjall_raw(path.to_path_buf()),
            vec![
                TableConfig::new(TABLE),
                TableConfig::new(TABLE_B),
                TableConfig::new(TABLE_VEC),
            ],
        )
    };
    // Windows releases the file lock of a dropped store late.
    for _ in 0..10 {
        if let Ok(repo) = open().await {
            return repo;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    open().await.expect("open fjall repo (vec)")
}

/// The Phase 5d vector child scenario: open the repo, create a vector
/// index, stage a vector through `insert_tx`, commit → the crash seam
/// fires inside `commit_tx` (either `phase5c` before the delta append, or
/// `phase5d_delta` after it).
async fn run_child_scenario_vec(path: PathBuf) {
    let repo = open_repo_vec(&path).await;
    let tbl = repo.get_table(TABLE_VEC).await.unwrap();
    let emb_id = field_id(&repo, &tbl, "embedding").await;
    tbl.create_index_v2(&vector_index_op(emb_id)).await.unwrap();

    let (mut tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tbl.insert_tx(&vec_record(emb_id, &[1.0, 0.0, 0.0]), Some(&mut tx))
        .await
        .unwrap();

    // commit_tx reads SHAMIR_TEST_CRASH_AFTER and aborts at the seam.
    let _ = repo.commit_tx(tx).await;
    drop(guard);
}

/// Child entrypoint for the Phase 5d vector scenario.
#[test]
fn child_entrypoint_vec() {
    if std::env::var(CHILD_SENTINEL_VEC).is_err() {
        return;
    }
    let path = PathBuf::from(std::env::var(REPO_PATH).expect("child needs REPO_PATH"));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("child runtime");
    rt.block_on(run_child_scenario_vec(path));
}

/// Spawn the Phase 5d vector crash child.
async fn spawn_child_vec(phase: &str, repo_path: &Path) -> (std::process::ExitStatus, String) {
    let exe = std::env::current_exe().expect("current_exe");
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args([
        "--exact",
        "vector_delta::child_entrypoint_vec",
        "--nocapture",
    ])
    .env(CHILD_SENTINEL_VEC, "1")
    .env(CRASH_AFTER, phase)
    .env(REPO_PATH, repo_path);
    super::child_proc::run_crash_child(phase, cmd).await
}

/// Delta chunk keys (`__vec_snap__<id>.delta.<idx>`) the child left on disk,
/// read from the store itself: opening the repository recovers, and recovery
/// writes chunks of its own.
async fn delta_chunks_on_disk(path: &Path) -> usize {
    let repo = BoxRepoFactory::fjall_raw(path.to_path_buf())
        .create()
        .await
        .expect("open the raw store");
    let mut count = 0usize;
    for name in repo.stores_list().await.expect("list stores") {
        let store = repo.store_get(name).await.expect("store");
        let mut stream = store.scan_prefix_stream("__vec_snap__".into(), 100);
        while let Some(batch) = stream.next().await {
            count += batch
                .expect("scan")
                .iter()
                .filter(|(key, _)| key.as_slice().windows(7).any(|part| part == b".delta."))
                .count();
        }
    }
    count
}

/// Crash AFTER the pre-publish delta-chunk append (`phase5d_delta` seam),
/// BEFORE `version_guard.commit()`. The delta chunk is durable (the seam
/// flushes the shared backend before `abort`); the version is unpublished
/// so the inflight WAL marker survives → recovery replays the data record.
/// The vector IS searchable after restart.
///
/// #426 (VR-4 variant A) DIRECT durability proof: the pre-publish
/// `apply_vector_delta_phase` wrote a delta chunk BEFORE the crash, so
/// `highest_delta_chunk >= 1` after restart. This is the load-bearing
/// assertion — it proves the delta append ran pre-publish (variant A),
/// which was impossible before #426 (the append was post-publish, so a
/// crash between ack and the append left NO chunk). The symmetric control
/// (`crash_at_phase5c_vector_delta_chunk_absent`) proves the chunk is
/// ABSENT when the seam fires BEFORE the append, confirming the assertion
/// is not vacuous.
///
/// The vector is also searchable: the row reaches the version log only
/// during WAL replay, after the table opened, so recovery re-derives the
/// vectors of replayed rows (#2569). The chunk is counted before recovery,
/// which the open (`from_factory`) runs and which writes a chunk of its own.
#[tokio::test]
async fn crash_at_phase5d_delta_recovers_vector() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_path = dir.path().join("repo.redb");

    let (status, child_output) = spawn_child_vec("phase5d_delta", &repo_path).await;
    assert!(
        !status.success(),
        "vec child must die abnormally at phase5d_delta; got {status:?}\n{child_output}"
    );

    let chunks = delta_chunks_on_disk(&repo_path).await;

    // REOPEN over the same on-disk image.
    let repo = open_repo_vec(&repo_path).await;
    let tbl = repo.get_table(TABLE_VEC).await.unwrap();

    let replayed = repo.recover_v2_inflight().await.expect("recovery");
    assert_eq!(
        replayed, 1,
        "the committed entry must be replayed once (inflight WAL marker survived)"
    );

    // The data record is present (WAL replay materialized the Put).
    let data = store_record_count(&tbl).await;
    assert_eq!(data, 1, "data record materialized by recovery");

    // DIRECT variant-A proof: the pre-publish delta append wrote a chunk
    // BEFORE the crash. Before #426 the append was post-publish, so a crash
    // at this seam left no chunk.
    assert!(
        chunks >= 1,
        "phase5d_delta: the pre-publish delta append (variant A) must have \
         written a durable delta chunk BEFORE the crash (got {chunks} chunks)"
    );
    assert_eq!(vector_hits(&tbl).await, 1, "the replayed row is searchable");
}

/// Symmetric control: crash at `phase5c` (BEFORE the Phase 5d delta
/// append), so no chunk is on disk. Recovery replays the data record and
/// re-derives its vector (#2569). Red before: the open rebuilt the graph from
/// a store that holds no row, and nothing added the replayed one.
#[tokio::test]
async fn crash_at_phase5c_vector_delta_chunk_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_path = dir.path().join("repo.redb");

    let (status, child_output) = spawn_child_vec("phase5c", &repo_path).await;
    assert!(
        !status.success(),
        "vec child must die abnormally at phase5c; got {status:?}\n{child_output}"
    );

    let chunks = delta_chunks_on_disk(&repo_path).await;
    assert_eq!(
        chunks, 0,
        "phase5c (pre-delta-append): no delta chunk must be on disk (got \
         {chunks} chunks); the seam fired before the append ran"
    );

    let repo = open_repo_vec(&repo_path).await;
    let tbl = repo.get_table(TABLE_VEC).await.unwrap();
    let replayed = repo.recover_v2_inflight().await.expect("recovery");
    assert_eq!(replayed, 1, "inflight entry replayed once");

    let data = store_record_count(&tbl).await;
    assert_eq!(data, 1, "data record materialized by recovery");
    assert_eq!(vector_hits(&tbl).await, 1, "the replayed row is searchable");
}

/// Rows the vector index returns for the child's embedding.
async fn vector_hits(tbl: &TableManager) -> usize {
    let backends = tbl.index2_read_view().backends().await;
    let query = IndexQuery::Vector {
        vec: vec![1.0, 0.0, 0.0],
        k: 10,
        opts: Default::default(),
    };
    match backends
        .first()
        .expect("vector backend")
        .lookup(query)
        .await
        .expect("vector lookup")
    {
        IndexResult::Ranked(rows) => rows.len(),
        _ => panic!("expected a ranked result"),
    }
}

// Single-element `for` loops are intentional: the N-ladders were collapsed
// to their smallest variant when migrating to the fixed-iteration harness,
// but the loop structure is kept so the ladder can be re-expanded ad-hoc.
#![allow(clippy::single_element_loop)]
//! Stage 4.D.6 / 4.H pipeline benchmarks: `bench_insert_tx_vs_non_tx`,
//! `bench_batch_insert_pipeline` (N-record execute_batch tx vs non-tx, D5),
//! `bench_commit_tx_phase_breakdown` (baseline empty / Phase 2 SSI scaling /
//! Phase 5 write scaling across 1 vs N tables), `bench_provider_overhead`
//! (stub vs real VersionProvider, SSI read-set validation), and
//! `bench_commit_phase5c_indexed_fjall` (N postings to an indexed table).
//! Migrated to `bench_scale_tool`: every workload drives a fresh repo/tx/tempdir per iteration via
//! `bench_batched_async` (setup untimed, only the insert/commit routine is timed); the indexed
//! `batch_pipeline` cell additionally needs a persistent disjoint-key counter across iterations
//! (shared state outside any single setup call), as in `iter_custom`.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::query::batch::{
    execute_batch as execute_batch_raw, AccessGate, AdminExecutor, Authorized, BatchError, BatchOp,
    BatchRequest, BatchResolver, BatchResponse, FunctionInvoker, QueryEntry, TableResolver,
};
#[cfg(feature = "fjall")]
use shamir_engine::repo::BoxRepoFactory;
use shamir_engine::repo::{BoxRepo, RepoInstance};
use shamir_engine::table::{TableConfig, TableManager};
use shamir_engine::tx::commit_tx;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_builder::write::doc;
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::{ByteBuf, DVal, InsertOp};
use shamir_query_types::TableRef;
use shamir_storage::error::DbResult;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::VersionProvider;
use shamir_tx::{CommitVisibility, IndexWriteOp, IsolationLevel, StagingStore, TxContext, TxId};
use shamir_types::access::{AccessError, Action, Actor, ResourcePath};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
/// Bench-only always-allow [`AccessGate`] (#1199): this bench measures
/// execution mechanics, not the authorization seam — the bypass is explicit.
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
/// Pre-#1199 call shape, preserved for this bench: mint an [`Authorized`]
/// token via [`BenchAllowAll`] and call the real `execute_batch`.
async fn execute_batch(
    request: &BatchRequest,
    resolver: &dyn BatchResolver,
    admin: Option<&dyn AdminExecutor>,
    invoker: Option<&dyn FunctionInvoker>,
    actor: Actor,
    db_name: &str,
) -> Result<BatchResponse, BatchError> {
    let auth = Authorized::authorize(request, actor, db_name, &BenchAllowAll)
        .await
        .expect("BenchAllowAll never denies");
    execute_batch_raw(auth, resolver, admin, invoker).await
}
async fn dict_scope(table: &TableManager, names: &[&str]) -> Rc<dyn FieldResolver> {
    let interner = table.interner_for_test().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in names {
        let key = interner.touch_ind(name).unwrap().into_key();
        dict.touch(name, FieldId::new(key.id()).unwrap()).unwrap();
    }
    Rc::new(dict)
}
/// Encode one id-keyed storage MessagePack record (FK1 `records_idmsgpack`
/// shape): resolve textual fields via the fixture scope, wire-encode.
fn encode_record(scope: &dyn FieldResolver, fields: &[(&str, DVal)]) -> ByteBuf {
    let mut map: shamir_types::types::common::TMap<FieldId, DVal> =
        shamir_types::types::common::new_map_wc(fields.len());
    for (name, value) in fields {
        let id = scope.field(name).expect("fixture field interned");
        map.insert(id, value.clone());
    }
    let bytes = wire_encode(&DVal::Map(map)).expect("encode id-keyed record");
    ByteBuf::from(bytes)
}
fn make_repo() -> RepoInstance {
    let repo = Arc::new(InMemoryRepo::new());
    let instance = RepoInstance::new("bench".into(), BoxRepo::InMemory(repo), Vec::new());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let permit = rt.block_on(instance.write_domain().admit()).unwrap();
    rt.block_on(instance.add_table_admitted(TableConfig::new("bench_table".to_string()), &permit))
        .unwrap();
    drop(permit);
    instance
}
struct Resolver {
    repo: RepoInstance,
}
#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.repo.get_table(&table_ref.table).await
    }
}
#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<shamir_engine::tx::RepoCore> {
        Ok(self.repo.core().clone())
    }
}
fn main() {
    let mut h = Harness::new("tx_pipeline", env!("CARGO_MANIFEST_DIR"));

    // ── bench_insert_tx_vs_non_tx: single-record tx vs non-tx ──────────
    {
        let repo = make_repo();
        h.bench_batched_async(
            "tx_overhead/single_insert/non_tx",
            move || {
                let repo = repo.clone();
                async move { repo.get_table("bench_table").await.unwrap() }
            },
            move |tbl| async move {
                tbl.insert(&InnerValue::Str("v".into())).await.unwrap();
            },
        );
    }
    {
        let repo = make_repo();
        h.bench_batched_async(
            "tx_overhead/single_insert/tx_staged",
            move || {
                let repo = repo.clone();
                async move {
                    let tbl = repo.get_table("bench_table").await.unwrap();
                    (repo, tbl)
                }
            },
            move |(repo, tbl)| async move {
                let (mut tx, _g) = repo
                    .begin_tx(shamir_tx::IsolationLevel::Snapshot)
                    .await
                    .unwrap();
                let _ = tbl
                    .insert_tx(&InnerValue::Str("v".into()), Some(&mut tx))
                    .await
                    .unwrap();
                let _ = repo.commit_tx(tx).await.unwrap();
            },
        );
    }
    // ── bench_batch_insert_pipeline: N-record execute_batch, tx vs non_tx ──
    // Scaled ladder collapsed to n=1; the harness owns repetition count.
    for &n in &[1usize] {
        for transactional in [false, true] {
            let label = if transactional { "tx" } else { "non_tx" };
            let repo = make_repo();
            h.bench_batched_async(
                &format!("tx_overhead/batch_pipeline/{label}/{n}"),
                move || {
                    let resolver = Resolver { repo: repo.clone() };
                    // Untimed: lower rows to id-keyed storage MessagePack (FK1).
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    let records = rt.block_on(async {
                        let tbl = repo.get_table("bench_table").await.unwrap();
                        let scope = dict_scope(&tbl, &["i"]).await;
                        (0..n)
                            .map(|i| encode_record(&scope, &[("i", DVal::Int(i as i64))]))
                            .collect::<Vec<ByteBuf>>()
                    });
                    async move { (resolver, records) }
                },
                move |(resolver, records)| {
                    let mut queries = new_map();
                    queries.insert(
                        OpSlot(0),
                        QueryEntry {
                            op: BatchOp::Insert(InsertOp {
                                insert_into: TableRef::new("bench_table"),
                                records_idmsgpack: records,
                                select: None,
                                on_conflict: None,
                            }),
                            return_result: true,
                            abort_on_skip: false,
                            after: Vec::new(),
                            when: None,
                        },
                    );
                    let request = BatchRequest::default()
                        .with_id(1)
                        .with_name(None)
                        .with_transactional(transactional)
                        .with_isolation(None)
                        .with_visibility_wait(None)
                        .with_durability(None)
                        .with_index_visibility(None)
                        .with_queries(queries)
                        .with_return_all(false)
                        .with_return_only(None)
                        .with_limits(Default::default())
                        .with_interner_epochs(Default::default())
                        .with_scopes(Vec::new());
                    async move {
                        let _ =
                            execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                                .await
                                .unwrap();
                    }
                },
            );
        }
    }
    // fire-and-forget variant — return_result=false, exercising the
    // result_build skip fast-path. Scaled ladder collapsed to n=1.
    for &n in &[1usize] {
        for transactional in [false, true] {
            let label = if transactional { "tx" } else { "non_tx" };
            let repo = make_repo();
            h.bench_batched_async(
                &format!("tx_overhead/batch_pipeline/{label}/{n}_no_result"),
                move || {
                    let resolver = Resolver { repo: repo.clone() };
                    // Untimed: lower rows to id-keyed storage MessagePack (FK1).
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    let records = rt.block_on(async {
                        let tbl = repo.get_table("bench_table").await.unwrap();
                        let scope = dict_scope(&tbl, &["i"]).await;
                        (0..n)
                            .map(|i| encode_record(&scope, &[("i", DVal::Int(i as i64))]))
                            .collect::<Vec<ByteBuf>>()
                    });
                    async move { (resolver, records) }
                },
                move |(resolver, records)| {
                    let mut queries = new_map();
                    queries.insert(
                        OpSlot(0),
                        QueryEntry {
                            op: BatchOp::Insert(InsertOp {
                                insert_into: TableRef::new("bench_table"),
                                records_idmsgpack: records,
                                select: None,
                                on_conflict: None,
                            }),
                            return_result: false,
                            abort_on_skip: false,
                            after: Vec::new(),
                            when: None,
                        },
                    );
                    let request = BatchRequest::default()
                        .with_id(1)
                        .with_name(None)
                        .with_transactional(transactional)
                        .with_isolation(None)
                        .with_visibility_wait(None)
                        .with_durability(None)
                        .with_index_visibility(None)
                        .with_queries(queries)
                        .with_return_all(false)
                        .with_return_only(None)
                        .with_limits(Default::default())
                        .with_interner_epochs(Default::default())
                        .with_scopes(Vec::new());
                    async move {
                        let _ =
                            execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                                .await
                                .unwrap();
                    }
                },
            );
        }
    }

    // Indexed variant — 1 unique index (`uniq_email`) + 1 regular index
    // (`by_city`). DDL is hoisted OUTSIDE the timed section (built ONCE);
    // each iteration inserts into the SAME table using disjoint keys via a
    // shared `AtomicU64` counter held above the harness registration (as the
    // original Criterion `iter_counter`). Scaled ladder collapsed to n=100
    // (n=1000 was ~25ms/call, above the ≤10ms harness budget).
    for &n in &[100usize] {
        for transactional in [false, true] {
            let label = if transactional { "tx" } else { "non_tx" };

            let indexed_repo = make_repo();
            {
                // One-time DDL, untimed (throwaway current-thread runtime).
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let tbl = rt.block_on(indexed_repo.get_table("bench_table")).unwrap();
                rt.block_on(tbl.create_unique_index("uniq_email", &["email"]))
                    .unwrap();
                rt.block_on(tbl.create_index("by_city", &["city"])).unwrap();
                drop(tbl);
            }

            let iter_counter = Arc::new(AtomicU64::new(0));

            h.bench_batched_async(
                &format!("tx_overhead/batch_pipeline/indexed/{label}/{n}"),
                {
                    let indexed_repo = indexed_repo.clone();
                    let iter_counter = Arc::clone(&iter_counter);
                    move || {
                        let resolver = Resolver {
                            repo: indexed_repo.clone(),
                        };
                        let ic = iter_counter.fetch_add(1, Ordering::Relaxed);
                        // Untimed: lower rows to id-keyed storage MessagePack (FK1).
                        let rt = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .unwrap();
                        let records = rt.block_on(async {
                            let tbl = indexed_repo.get_table("bench_table").await.unwrap();
                            let scope = dict_scope(&tbl, &["email", "city", "score"]).await;
                            (0..n)
                                .map(|i| {
                                    encode_record(
                                        &scope,
                                        &[
                                            (
                                                "email",
                                                DVal::String(format!("user_{ic}_{i}@example.com")),
                                            ),
                                            ("city", DVal::String(format!("c_{}", i % 8))),
                                            ("score", DVal::Int(i as i64)),
                                        ],
                                    )
                                })
                                .collect::<Vec<ByteBuf>>()
                        });
                        async move { (resolver, records) }
                    }
                },
                move |(resolver, records)| {
                    let mut queries = new_map();
                    queries.insert(
                        OpSlot(0),
                        QueryEntry {
                            op: BatchOp::Insert(InsertOp {
                                insert_into: TableRef::new("bench_table"),
                                records_idmsgpack: records,
                                select: None,
                                on_conflict: None,
                            }),
                            return_result: false,
                            abort_on_skip: false,
                            after: Vec::new(),
                            when: None,
                        },
                    );
                    let request = BatchRequest::default()
                        .with_id(1)
                        .with_name(None)
                        .with_transactional(transactional)
                        .with_isolation(None)
                        .with_visibility_wait(None)
                        .with_durability(None)
                        .with_index_visibility(None)
                        .with_queries(queries)
                        .with_return_all(false)
                        .with_return_only(None)
                        .with_limits(Default::default())
                        .with_interner_epochs(Default::default())
                        .with_scopes(Vec::new());
                    async move {
                        execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                            .await
                            .unwrap();
                    }
                },
            );
        }
    }

    // ── bench_commit_tx_phase_breakdown: baseline empty Tx (Phase 3 + 4 + 6 + 7 fixed overhead).
    {
        let repo = make_repo();
        {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(repo.get_table("bench_table")).unwrap();
        }
        h.bench_batched_async(
            "commit_tx/phases/baseline_empty",
            {
                let repo = repo.clone();
                move || {
                    let repo = repo.clone();
                    async move { repo }
                }
            },
            move |repo| async move {
                let (tx, _g) = repo
                    .begin_tx(shamir_tx::IsolationLevel::Snapshot)
                    .await
                    .unwrap();
                let _ = repo.commit_tx(tx).await.unwrap();
            },
        );
    }

    // Phase 2 scaling: Serializable with N read_set entries (collapsed to n=10).
    for &n in &[10usize] {
        let repo = make_repo();
        {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(repo.get_table("bench_table")).unwrap();
        }
        h.bench_batched_async(
            &format!("commit_tx/phases/ssi_validate/{n}"),
            {
                let repo = repo.clone();
                move || {
                    let repo = repo.clone();
                    async move { repo }
                }
            },
            move |repo| async move {
                let (mut tx, _g) = repo
                    .begin_tx(shamir_tx::IsolationLevel::Serializable)
                    .await
                    .unwrap();
                let table_id = shamir_engine::table::table_token_for("bench_table");
                for i in 0..n {
                    tx.record_read(table_id, bytes::Bytes::from(format!("k{i}")), 0);
                }
                let _ = repo.commit_tx(tx).await.unwrap();
            },
        );
    }

    // Phase 5 scaling: write N keys into 1 vs 5 tables (collapsed to 1 table).
    for table_count in [1usize] {
        let repo = make_repo();
        {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            for i in 0..table_count {
                let name = format!("phase5_tbl_{i}");
                if !repo.has_table(&name) {
                    let permit = rt.block_on(repo.write_domain().admit()).unwrap();
                    rt.block_on(repo.add_table_admitted(TableConfig::new(name.clone()), &permit))
                        .unwrap();
                    drop(permit);
                    rt.block_on(repo.get_table(&name)).unwrap();
                }
            }
        }

        let n = 100usize;
        h.bench_batched_async(
            &format!("commit_tx/phases/write_100_keys/{table_count}_tables"),
            {
                let repo = repo.clone();
                move || {
                    let repo = repo.clone();
                    async move { repo }
                }
            },
            move |repo| async move {
                let (mut tx, _g) = repo
                    .begin_tx(shamir_tx::IsolationLevel::Snapshot)
                    .await
                    .unwrap();
                for i in 0..table_count {
                    let tbl = repo.get_table(&format!("phase5_tbl_{i}")).await.unwrap();
                    for _ in 0..n {
                        let _ = tbl
                            .insert_tx(&InnerValue::Str("v".into()), Some(&mut tx))
                            .await
                            .unwrap();
                    }
                }
                let _ = repo.commit_tx(tx).await.unwrap();
            },
        );
    }

    // ── bench_provider_overhead ──────────────────────────────────────────
    {
        /// Always Some(0) — minimum-cost mock.
        struct StubAlwaysZero;
        impl VersionProvider for StubAlwaysZero {
            fn version_of(&self, _: u64, _: &bytes::Bytes) -> Option<u64> {
                Some(0)
            }
        }

        // Ladder collapsed to n=100.
        for &n in &[100usize] {
            let stub_repo = make_repo();
            let real_repo = make_repo();
            {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(stub_repo.get_table("bench_table")).unwrap();
                rt.block_on(real_repo.get_table("bench_table")).unwrap();
            }

            h.bench_batched_async(
                &format!("commit_tx/provider_overhead/stub_provider/{n}"),
                {
                    let stub_repo = stub_repo.clone();
                    move || {
                        let repo = stub_repo.clone();
                        async move { repo }
                    }
                },
                move |repo| async move {
                    let (mut tx, _g) = repo
                        .begin_tx(shamir_tx::IsolationLevel::Serializable)
                        .await
                        .unwrap();
                    tx.set_version_provider(Arc::new(StubAlwaysZero));
                    let table_id = shamir_engine::table::table_token_for("bench_table");
                    for i in 0..n {
                        tx.record_read(table_id, bytes::Bytes::from(format!("k{i}")), 0);
                    }
                    let _ = repo.commit_tx(tx).await.unwrap();
                },
            );

            h.bench_batched_async(
                &format!("commit_tx/provider_overhead/real_provider/{n}"),
                {
                    let real_repo = real_repo.clone();
                    move || {
                        let repo = real_repo.clone();
                        async move { repo }
                    }
                },
                move |repo| async move {
                    let (mut tx, _g) = repo
                        .begin_tx(shamir_tx::IsolationLevel::Serializable)
                        .await
                        .unwrap();
                    let table_id = shamir_engine::table::table_token_for("bench_table");
                    for i in 0..n {
                        tx.record_read(table_id, bytes::Bytes::from(format!("k{i}")), 0);
                    }
                    let _ = repo.commit_tx(tx).await.unwrap();
                },
            );
        }
    }

    // ── bench_commit_phase5c_indexed_fjall ─────────────────────────────
    // Each iter provisions a fresh tempdir + fjall-backed RepoInstance, a
    // `by_city` index, and ONE transactional BatchRequest inserting `n` rows
    // (all untimed setup). Ladder collapsed to n=100: I/O-bound (keyspace
    // init + fsync dominate), so smaller N does not shrink time.
    #[cfg(feature = "fjall")]
    for &n in &[100usize] {
        h.bench_batched_async(
            &format!("commit_tx/phase5c_indexed_fjall/{n}"),
            move || async move {
                let tempdir = tempfile::TempDir::new().expect("tempdir");
                let factory = BoxRepoFactory::fjall_raw(tempdir.path().to_path_buf());
                let repo = RepoInstance::from_factory(
                    "bench".into(),
                    factory,
                    vec![TableConfig::new("indexed".to_string())],
                )
                .await
                .unwrap();
                let tbl = repo.get_table("indexed").await.unwrap();
                tbl.create_index("by_city", &["city"]).await.unwrap();
                drop(tbl);

                let resolver = Resolver { repo: repo.clone() };
                // Untimed: lower rows to id-keyed storage MessagePack (FK1).
                let scope = {
                    let t = repo.get_table("indexed").await.unwrap();
                    dict_scope(&t, &["city", "score"]).await
                };
                let records: Vec<ByteBuf> = (0..n)
                    .map(|i| {
                        encode_record(
                            &scope,
                            &[
                                ("city", DVal::String(format!("c_{}", i % 8))),
                                ("score", DVal::Int(i as i64)),
                            ],
                        )
                    })
                    .collect();
                let mut queries = new_map();
                queries.insert(
                    OpSlot(0),
                    QueryEntry {
                        op: BatchOp::Insert(InsertOp {
                            insert_into: TableRef::new("indexed"),
                            records_idmsgpack: records,
                            select: None,
                            on_conflict: None,
                        }),
                        return_result: false,
                        abort_on_skip: false,
                        after: Vec::new(),
                        when: None,
                    },
                );
                let request = BatchRequest::default()
                    .with_id(1)
                    .with_name(None)
                    .with_transactional(true)
                    .with_isolation(None)
                    .with_visibility_wait(None)
                    .with_durability(None)
                    .with_index_visibility(None)
                    .with_queries(queries)
                    .with_return_all(false)
                    .with_return_only(None)
                    .with_limits(Default::default())
                    .with_interner_epochs(Default::default())
                    .with_scopes(Vec::new());
                (resolver, request, tempdir, repo)
            },
            move |(resolver, request, tempdir, repo)| async move {
                let _ = execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                    .await
                    .unwrap();
                drop(repo);
                drop(tempdir);
            },
        );
    }

    // ── bench_async_commit_index_heavy: commit latency on an INDEX-HEAVY tx, sync vs
    // async-index visibility. Each iter creates a fresh repo/staging tx
    // (untimed setup) and times ONE `commit_tx` call; the background tail is
    // joined AFTER the timed call in the same routine (no leak across
    // iterations), matching the original bench's `commit_tx`-only latency.
    {
        // Ladder collapsed to n=100: fjall cells are fsync-bound, inmem cells ~1ms — under budget.
        for &n in &[100usize] {
            // In-memory backend.
            for visibility in [CommitVisibility::Synchronous, CommitVisibility::AsyncIndex] {
                let label = match visibility {
                    CommitVisibility::Synchronous => "sync",
                    CommitVisibility::AsyncIndex => "async",
                };
                h.bench_batched_async(
                    &format!("commit_tx/async_visibility_index_heavy/inmem_{label}/{n}"),
                    move || async move {
                        let repo = make_repo();
                        let tbl = repo.get_table("bench_table").await.unwrap();
                        let token = shamir_engine::table::table_token_for("bench_table");

                        let mut staging = StagingStore::new(Arc::clone(tbl.data_store_for_test()));
                        for i in 0..n {
                            let rid = RecordId::new();
                            let body = InnerValue::Str(format!("v{}", i)).to_bytes().unwrap();
                            staging.set(rid.to_bytes().into(), body);
                        }
                        let mut tx = TxContext::new(
                            TxId::new(7_900_000 + n as u64),
                            0,
                            0,
                            IsolationLevel::Snapshot,
                        );
                        tx.write_set.insert(token, staging);
                        for i in 0..n {
                            tx.index_write_set.push((
                                token,
                                IndexWriteOp::SetPosting {
                                    key: bytes::Bytes::from(format!("idx_k_{}", i)),
                                    value: bytes::Bytes::from(format!("idx_v_{}", i)),
                                    provenance: Default::default(),
                                },
                            ));
                        }
                        tx.set_visibility(visibility);
                        (tx, repo)
                    },
                    move |(tx, repo)| async move {
                        let mut outcome = commit_tx(tx, repo.core()).await.unwrap();
                        if let Some(bg) = outcome.take_background() {
                            let _ = bg.join().await;
                        }
                    },
                );
            }

            // Fjall backend.
            #[cfg(feature = "fjall")]
            for visibility in [CommitVisibility::Synchronous, CommitVisibility::AsyncIndex] {
                let label = match visibility {
                    CommitVisibility::Synchronous => "sync",
                    CommitVisibility::AsyncIndex => "async",
                };
                h.bench_batched_async(
                    &format!("commit_tx/async_visibility_index_heavy/fjall_{label}/{n}"),
                    move || async move {
                        let tempdir = tempfile::TempDir::new().expect("tempdir");
                        let factory = BoxRepoFactory::fjall_raw(tempdir.path().to_path_buf());
                        let repo = RepoInstance::from_factory(
                            "bench".into(),
                            factory,
                            vec![TableConfig::new("bench_table".to_string())],
                        )
                        .await
                        .unwrap();
                        let tbl = repo.get_table("bench_table").await.unwrap();
                        let token = shamir_engine::table::table_token_for("bench_table");

                        let mut staging = StagingStore::new(Arc::clone(tbl.data_store_for_test()));
                        for i in 0..n {
                            let rid = RecordId::new();
                            let body = InnerValue::Str(format!("v{}", i)).to_bytes().unwrap();
                            staging.set(rid.to_bytes().into(), body);
                        }
                        let mut tx = TxContext::new(
                            TxId::new(7_900_500 + n as u64),
                            0,
                            0,
                            IsolationLevel::Snapshot,
                        );
                        tx.write_set.insert(token, staging);
                        for i in 0..n {
                            tx.index_write_set.push((
                                token,
                                IndexWriteOp::SetPosting {
                                    key: bytes::Bytes::from(format!("idx_k_{}", i)),
                                    value: bytes::Bytes::from(format!("idx_v_{}", i)),
                                    provenance: Default::default(),
                                },
                            ));
                        }
                        tx.set_visibility(visibility);
                        (tx, repo, tempdir)
                    },
                    move |(tx, repo, tempdir)| async move {
                        let mut outcome = commit_tx(tx, repo.core()).await.unwrap();
                        if let Some(bg) = outcome.take_background() {
                            let _ = bg.join().await;
                        }
                        drop(repo);
                        drop(tempdir);
                    },
                );
            }
        }
    }

    // ── bench_read_scan: 1000 rows inserted ONCE (shared, read-only fixture — reads don't mutate).
    {
        let (scope, repo) = {
            let r = make_repo();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let resolver = Resolver { repo: r.clone() };
                let tbl = r.get_table("bench_table").await.unwrap();
                // One scope over all fixture fields (actual interner IDs):
                // lowers insert rows (FK1) and serves the read queries below.
                let scope = dict_scope(&tbl, &["id", "score", "category", "name"]).await;
                let records: Vec<ByteBuf> = (0..1000usize)
                    .map(|i| {
                        let dval = doc()
                            .set("id", format!("k{i}"))
                            .unwrap()
                            .set("score", i as i64)
                            .unwrap()
                            .set("category", (i % 10) as i64)
                            .unwrap()
                            .set("name", format!("name_{i}"))
                            .unwrap()
                            .build(&scope)
                            .expect("fixture fields interned");
                        ByteBuf::from(wire_encode(&dval).expect("encode id-keyed record"))
                    })
                    .collect();
                let mut queries = new_map();
                queries.insert(
                    OpSlot(0),
                    QueryEntry {
                        op: BatchOp::Insert(InsertOp {
                            insert_into: TableRef::new("bench_table"),
                            records_idmsgpack: records,
                            select: None,
                            on_conflict: None,
                        }),
                        return_result: false,
                        abort_on_skip: false,
                        after: Vec::new(),
                        when: None,
                    },
                );
                let request = BatchRequest::default()
                    .with_id(1)
                    .with_name(None)
                    .with_transactional(false)
                    .with_isolation(None)
                    .with_visibility_wait(None)
                    .with_durability(None)
                    .with_index_visibility(None)
                    .with_queries(queries)
                    .with_return_all(false)
                    .with_return_only(None)
                    .with_limits(Default::default())
                    .with_interner_epochs(Default::default())
                    .with_scopes(Vec::new());
                execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                    .await
                    .unwrap();
                (scope, r)
            })
        };
        let resolver = Resolver { repo: repo.clone() };

        // Variant 1: scan all rows — baseline; pure scan + projection cost.
        {
            let resolver = resolver.repo.clone();
            let q = Query::from("bench_table")
                .build()
                .expect("bench scan query builds without a field scope");
            let req = {
                let mut queries = new_map();
                queries.insert(
                    OpSlot(0),
                    QueryEntry {
                        op: BatchOp::Read(q),
                        return_result: true,
                        abort_on_skip: false,
                        after: Vec::new(),
                        when: None,
                    },
                );
                BatchRequest::default()
                    .with_id(2)
                    .with_name(None)
                    .with_transactional(false)
                    .with_isolation(None)
                    .with_visibility_wait(None)
                    .with_durability(None)
                    .with_index_visibility(None)
                    .with_queries(queries)
                    .with_return_all(true)
                    .with_return_only(None)
                    .with_limits(Default::default())
                    .with_interner_epochs(Default::default())
                    .with_scopes(Vec::new())
            };
            h.bench_async("read_scan/scan_all_1000", move || {
                let resolver = Resolver {
                    repo: resolver.clone(),
                };
                let req = req.clone();
                async move {
                    execute_batch(&req, &resolver, None, None, Actor::System, "bench")
                        .await
                        .unwrap();
                }
            });
        }

        // Variant 2: selective filter 10% match (category == 5).
        {
            let resolver = resolver.repo.clone();
            let q = Query::from("bench_table")
                .with_scope(Rc::clone(&scope))
                .where_eq("category", 5i64)
                .build()
                .expect("bench query requires interned fixture fields");
            let req = {
                let mut queries = new_map();
                queries.insert(
                    OpSlot(0),
                    QueryEntry {
                        op: BatchOp::Read(q),
                        return_result: true,
                        abort_on_skip: false,
                        after: Vec::new(),
                        when: None,
                    },
                );
                BatchRequest::default()
                    .with_id(3)
                    .with_name(None)
                    .with_transactional(false)
                    .with_isolation(None)
                    .with_visibility_wait(None)
                    .with_durability(None)
                    .with_index_visibility(None)
                    .with_queries(queries)
                    .with_return_all(true)
                    .with_return_only(None)
                    .with_limits(Default::default())
                    .with_interner_epochs(Default::default())
                    .with_scopes(Vec::new())
            };
            h.bench_async("read_scan/scan_filtered_10pct", move || {
                let resolver = Resolver {
                    repo: resolver.clone(),
                };
                let req = req.clone();
                async move {
                    execute_batch(&req, &resolver, None, None, Actor::System, "bench")
                        .await
                        .unwrap();
                }
            });
        }

        // Variant 3: selective filter 0.1% match (score == 42).
        {
            let resolver = resolver.repo.clone();
            let q = Query::from("bench_table")
                .with_scope(Rc::clone(&scope))
                .where_eq("score", 42i64)
                .build()
                .expect("bench query requires interned fixture fields");
            let req = {
                let mut queries = new_map();
                queries.insert(
                    OpSlot(0),
                    QueryEntry {
                        op: BatchOp::Read(q),
                        return_result: true,
                        abort_on_skip: false,
                        after: Vec::new(),
                        when: None,
                    },
                );
                BatchRequest::default()
                    .with_id(4)
                    .with_name(None)
                    .with_transactional(false)
                    .with_isolation(None)
                    .with_visibility_wait(None)
                    .with_durability(None)
                    .with_index_visibility(None)
                    .with_queries(queries)
                    .with_return_all(true)
                    .with_return_only(None)
                    .with_limits(Default::default())
                    .with_interner_epochs(Default::default())
                    .with_scopes(Vec::new())
            };
            h.bench_async("read_scan/scan_filtered_1pct", move || {
                let resolver = Resolver {
                    repo: resolver.clone(),
                };
                let req = req.clone();
                async move {
                    execute_batch(&req, &resolver, None, None, Actor::System, "bench")
                        .await
                        .unwrap();
                }
            });
        }
    }

    h.run();
}

//! Bench for #1099: O(N²) scaling in transactional UPDATEs with unique indexes.
//!
//! Measures the cost of `update_tx_bytes` when called PER ROW on tables WITH
//! a unique index. Before the #1099 fix, the O(N²) shape came from
//! `touched_records_in_tx` walking `tx.write_set[table]` from scratch on
//! each row; that function has since been deleted and replaced with an
//! on-demand `is_record_touched` probe (an O(1) check called only when a
//! durable conflict is actually found).
//!
//! Scaling is near-linear (4× for 4× rows, not ~8-12×) for THIS bench's
//! specific workload (the UPDATE leaves the unique column unchanged, so
//! `released_unique_keys_in_tx` sees an empty/near-empty `index_write_set`
//! suffix on every row and cannot exercise its own cost at all). This bench
//! does NOT cover the `released_unique_keys_in_tx` walk — see
//! `p1108_released_unique_growth.rs` for a workload where
//! `tx.index_write_set` genuinely GROWS across rows (the natural worst case
//! for that function, closed by #1108's incremental cache).

use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::query::batch::{
    execute_batch as execute_batch_raw, AccessGate, AdminExecutor, Authorized, BatchError, BatchOp,
    BatchRequest, BatchResolver, BatchResponse, FunctionInvoker, QueryEntry, TableResolver,
};
use shamir_engine::query::filter::{Filter, FilterValue};
use shamir_engine::repo::{BoxRepo, RepoInstance};
use shamir_engine::table::{TableConfig, TableManager};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::ByteBuf;
use shamir_query_types::write::{DVal, InsertOp, UpdateOp};
use shamir_query_types::TableRef;
use shamir_storage::error::DbResult;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_types::access::{AccessError, Action, Actor, ResourcePath};
use shamir_types::core::interner::TouchInd;
use shamir_types::types::common::new_map;

/// Bench-only always-allow [`AccessGate`] (#1199): this bench measures
/// execution mechanics, not the authorization seam, so the bypass is an
/// explicit, named choice rather than a silent default.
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

/// Pre-#1199 call shape, preserved for this bench: mints an [`Authorized`]
/// token via [`BenchAllowAll`] and calls the real `execute_batch`.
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

async fn key_id(tbl: &TableManager, name: &str) -> u64 {
    let interner = tbl.interner_for_test().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

fn id_dval_record(fields: impl IntoIterator<Item = (FieldId, DVal)>) -> ByteBuf {
    let mut m = new_map();
    for (field, value) in fields {
        m.insert(field, value);
    }
    ByteBuf::from(wire_encode(&DVal::Map(m)).expect("literal DVal record always encodes"))
}

fn main() {
    let mut h = Harness::new("p1099_touched_probe", env!("CARGO_MANIFEST_DIR"));

    // Benchmark: Transactional UPDATE N rows on a table WITH a unique index.
    //
    // Before fix: O(N²) scaling because `update_tx_bytes` calls
    // `touched_records_in_tx` (O(N) set walk) on every row.
    // After fix: Near-linear scaling because we use O(1) on-demand probe.
    //
    // Expected before fix: N=400→1600, ~12× (68ms→827ms measured previously).
    // Expected after fix: N=400→1600, ~4× (near-linear).

    for &n in &[400usize, 800usize, 1600usize] {
        h.bench_batched_async(
            &format!("tx_update_unique_index/n_{n}"),
            move || async move {
                // FRESH instance per iteration (no shared state across bench iterations)
                let repo = Arc::new(InMemoryRepo::new());
                let instance =
                    RepoInstance::new("bench".into(), BoxRepo::InMemory(repo), Vec::new());
                let permit = instance.write_domain().admit().await.unwrap();
                instance
                    .add_table_admitted(TableConfig::new("users".to_string()), &permit)
                    .await
                    .unwrap();
                drop(permit);

                // Create table with unique index on 'email' field
                let tbl = instance.get_table("users").await.unwrap();
                tbl.create_unique_index("uniq_email", &["email"])
                    .await
                    .unwrap();
                let email_id = key_id(&tbl, "email").await;
                let name_id = key_id(&tbl, "name").await;
                let score_id = key_id(&tbl, "score").await;
                drop(tbl);

                let resolver = Resolver {
                    repo: instance.clone(),
                };
                let records_idmsgpack: Vec<ByteBuf> = (0..n)
                    .map(|i| {
                        id_dval_record([
                            (
                                FieldId::new(email_id).unwrap(),
                                DVal::String(format!("user_{i}@example.com")),
                            ),
                            (
                                FieldId::new(name_id).unwrap(),
                                DVal::String(format!("name_{i}")),
                            ),
                            (FieldId::new(score_id).unwrap(), DVal::Int(i as i64)),
                        ])
                    })
                    .collect();

                // First, insert N rows (setup, not timed)
                let mut insert_queries = new_map();
                insert_queries.insert(
                    OpSlot(0),
                    QueryEntry {
                        op: BatchOp::Insert(InsertOp {
                            insert_into: TableRef::new("users"),
                            records_idmsgpack,
                            select: None,

                            on_conflict: None,
                        }),
                        return_result: false,
                        abort_on_skip: false,
                        after: Vec::new(),
                        when: None,
                    },
                );
                let insert_request = BatchRequest::default()
                    .with_id(1)
                    .with_name(None)
                    .with_transactional(false)
                    .with_isolation(None)
                    .with_visibility_wait(None)
                    .with_durability(None)
                    .with_index_visibility(None)
                    .with_queries(insert_queries)
                    .with_return_all(false)
                    .with_return_only(None)
                    .with_limits(Default::default())
                    .with_interner_epochs(Default::default())
                    .with_scopes(Vec::new());

                // Build the update request (timed)
                let mut update_set = new_map();
                update_set.insert(FieldId::new(score_id).unwrap(), DVal::Int(999));
                let update_values = DVal::Map(update_set);

                let mut update_queries = new_map();
                update_queries.insert(
                    OpSlot(0),
                    QueryEntry {
                        op: BatchOp::Update(UpdateOp {
                            update: TableRef::new("users"),
                            where_clause: Some(Filter::Gt {
                                field: FieldTarget::Source(
                                    IdPath::new(vec![FieldId::new(score_id).unwrap()]).unwrap(),
                                ),
                                value: FilterValue::Int(0),
                            }),
                            set: update_values,
                            select: None,
                            expected_version: None,
                        }),
                        return_result: false,
                        abort_on_skip: false,
                        after: Vec::new(),
                        when: None,
                    },
                );
                let update_request = BatchRequest::default()
                    .with_id(2)
                    .with_name(None)
                    .with_transactional(true)
                    .with_isolation(None)
                    .with_visibility_wait(None)
                    .with_durability(None)
                    .with_index_visibility(None)
                    .with_queries(update_queries)
                    .with_return_all(false)
                    .with_return_only(None)
                    .with_limits(Default::default())
                    .with_interner_epochs(Default::default())
                    .with_scopes(Vec::new());

                // Insert rows (setup, not timed)
                execute_batch(
                    &insert_request,
                    &resolver,
                    None,
                    None,
                    Actor::System,
                    "bench",
                )
                .await
                .unwrap();
                (resolver, update_request)
            },
            |(resolver, update_request)| async move {
                // Transactional UPDATE (timed)
                execute_batch(
                    &update_request,
                    &resolver,
                    None,
                    None,
                    Actor::System,
                    "bench",
                )
                .await
                .unwrap();
            },
        );
    }

    h.run();
}

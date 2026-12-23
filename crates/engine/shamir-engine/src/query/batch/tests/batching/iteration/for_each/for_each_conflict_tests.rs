use futures::StreamExt;
use shamir_collections::new_map;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::batch::{BatchOp, IsolationLevel, TransactionStatus};
use shamir_query_types::filter::FilterValue;
use shamir_types::access::Actor;

use super::super::support::{
    batch_req, entry, entry_after, entry_silent, f_eq, for_each_op, insert_order_body,
    insert_row_op, nav_field, nav_index, order_ids_repo, qref, read_all, read_where, wrap_for_each,
    RowVal, TxTestResolver,
};
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::TableConfig;
#[cfg(feature = "fjall")]
use crate::tx::tests::drain::truncation::truncation_tests::reopen_disk_repo;
use shamir_query_types::write::{DVal, UpdateOp};

/// Resolver: on the EXECUTION-phase resolve of `gate` it runs `writer` (a real
/// transactional batch), committing a concurrent update between the body's
/// recorded SELECT and the body's commit — the `ssi_tests.rs`
/// `GateBarrierResolver` shape. `gate_resolves` 0 = `validate_tables`
/// (pre-execution), 1 = the stage-1 `g` resolve (`runner.rs`).
struct CommitConflictResolver {
    repo: RepoInstance,
    gate_resolves: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    writer_resolve_index: usize,
    writer: shamir_query_types::batch::BatchRequest,
}

#[async_trait::async_trait]
impl crate::query::batch::TableResolver for CommitConflictResolver {
    async fn resolve(
        &self,
        table_ref: &TableRef,
    ) -> shamir_storage::error::DbResult<crate::table::TableManager> {
        if table_ref.table == "gate" {
            let n = self
                .gate_resolves
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == self.writer_resolve_index {
                let writer_resolver = TxTestResolver {
                    repo: self.repo.clone(),
                };
                let resp = execute_batch(
                    &self.writer,
                    &writer_resolver,
                    None,
                    None,
                    Actor::System,
                    "test",
                )
                .await
                .expect("the concurrent writer batch must execute");
                let info = resp.transaction.expect("writer batch carries tx metadata");
                assert_eq!(
                    info.status,
                    TransactionStatus::Committed,
                    "writer must commit, got {info:?}"
                );
            }
        }
        self.repo.get_table(&table_ref.table).await
    }
}

#[async_trait::async_trait]
impl crate::query::batch::BatchResolver for CommitConflictResolver {
    async fn resolve_repo(
        &self,
        _repo_name: &str,
    ) -> shamir_storage::error::DbResult<crate::tx::RepoCore> {
        Ok(self.repo.core.clone())
    }
}

/// The concurrent writer: a transactional update that flips the seeded
/// `users` row's `uid` field to `"rewritten"`.
fn writer_for(users: &super::super::support::UserIds) -> shamir_query_types::batch::BatchRequest {
    let mut set = new_map();
    set.insert(users.uid, DVal::String("rewritten".into()));
    batch_req(
        1,
        true,
        vec![(
            0,
            entry_silent(BatchOp::Update(UpdateOp {
                update: TableRef::new("users"),
                where_clause: Some(f_eq(users.name, FilterValue::String("alice".into()))),
                set: DVal::Map(set),
                select: None,
                expected_version: None,
            })),
        )],
    )
}

fn seed_alice(users: &super::super::support::UserIds) -> shamir_query_types::batch::BatchRequest {
    batch_req(
        0,
        false,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[
                    (users.name, RowVal::Str("alice".to_string())),
                    (users.uid, RowVal::Str("initial".to_string())),
                ],
            ))),
        )],
    )
}

fn gate_probe_read(
    probe: shamir_query_types::read::FieldId,
    users_name: shamir_query_types::read::FieldId,
    user_slot: u64,
) -> shamir_query_types::filter::Filter {
    f_eq(
        probe,
        qref(user_slot, vec![nav_index(0), nav_field(users_name)]),
    )
}

#[tokio::test]
async fn transactional_body_commit_conflict_fails_the_iteration_with_tx_conflict() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![TableConfig::new("users"), TableConfig::new("gate")],
    )
    .await
    .unwrap();
    let tx_resolver = TxTestResolver { repo: repo.clone() };
    let users = super::super::support::user_ids_repo(&repo).await;
    let mut gate_dict = super::super::support::empty_scope();
    super::super::support::intern_ids_repo(&repo, "gate", &["probe"], &mut gate_dict).await;
    let probe = gate_dict.field("probe").unwrap();

    // Seed one visible row so the body's SELECT records a real version.
    let seed = seed_alice(&users);
    execute_batch(&seed, &tx_resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let writer = writer_for(&users);

    // Body (transactional, Serializable): SELECT the seeded row, then a gate
    // read in a later stage that runs the writer; the commit must detect it.
    let mut body = batch_req(
        2,
        true,
        vec![
            (0, entry(BatchOp::Read(read_all("users")))),
            (
                1,
                entry_after(
                    BatchOp::Read(read_where("gate", gate_probe_read(probe, users.name, 0))),
                    &[0],
                ),
            ),
        ],
    );
    body.isolation = Some(IsolationLevel::Serializable);

    let fe = for_each_op(FilterValue::Array(vec![FilterValue::Int(1)]), body);
    let req = wrap_for_each(fe);
    let resolver = CommitConflictResolver {
        repo: repo.clone(),
        gate_resolves: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        writer_resolve_index: 1,
        writer,
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("a commit-time conflict must fail the iteration, not yield an empty value");
    // The commit-time abort is classified by its typed WireFault (TxConflict,
    // numeric code 15); the iteration's error exposes that stable `tx_conflict`
    // classification, and the local message names the typed fault.
    assert_eq!(
        err.code(),
        Some("tx_conflict"),
        "the commit-time classification must reach the iteration's code, got: {err:?}"
    );
    match &err {
        crate::query::batch::BatchError::QueryError { message, .. } => {
            assert!(
                message.contains("fault tx_conflict (15)"),
                "the typed abort cause must stay in the message, got: {message}"
            );
        }
        other => panic!("expected a coded query error, got: {other:?}"),
    }
}

#[tokio::test]
async fn transactional_body_commit_conflict_after_committed_prefix_keeps_prefix_and_is_not_retryable(
) {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![
            TableConfig::new("users"),
            TableConfig::new("gate"),
            TableConfig::new("orders"),
        ],
    )
    .await
    .unwrap();
    let tx_resolver = TxTestResolver { repo: repo.clone() };
    let users = super::super::support::user_ids_repo(&repo).await;
    let orders = order_ids_repo(&repo).await;
    let mut gate_dict = super::super::support::empty_scope();
    super::super::support::intern_ids_repo(&repo, "gate", &["probe"], &mut gate_dict).await;
    let probe = gate_dict.field("probe").unwrap();

    let seed = seed_alice(&users);
    execute_batch(&seed, &tx_resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let writer = writer_for(&users);

    let mut body = batch_req(
        2,
        true,
        vec![
            (
                0,
                entry_silent(BatchOp::Insert(insert_row_op(
                    "orders",
                    &[(orders.user_id, super::super::support::RowVal::Int(1))],
                ))),
            ),
            (1, entry(BatchOp::Read(read_all("users")))),
            (
                2,
                entry_after(
                    BatchOp::Read(read_where("gate", gate_probe_read(probe, users.name, 1))),
                    &[1],
                ),
            ),
        ],
    );
    body.isolation = Some(IsolationLevel::Serializable);

    let fe = for_each_op(
        FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
        body,
    );
    let req = wrap_for_each(fe);
    let gate_resolves = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let resolver = CommitConflictResolver {
        repo: repo.clone(),
        gate_resolves: gate_resolves.clone(),
        // Resolve 0 is validate_tables; execution resolves are 1 (iteration 0)
        // and 2 (iteration 1), so only the latter injects the writer.
        writer_resolve_index: 2,
        writer,
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("the later iteration's commit conflict must fail the loop");
    // A retryable `tx_conflict` must not classify the request: replaying the
    // outer batch would repeat the committed prefix. The cause stays in the text.
    match &err {
        crate::query::batch::BatchError::QueryError { code, message, .. } => {
            assert_eq!(code.as_deref(), Some("transaction_aborted"), "got: {err:?}");
            assert!(
                // The abort's typed classification (TxConflict = 15) stays in the text.
                message.contains("fault tx_conflict (15)")
                    && message.contains("abort code tx_conflict"),
                "the abort cause must stay in the message, got: {message}"
            );
            assert!(
                message.contains("1 earlier iteration(s) committed"),
                "the committed prefix must be named, got: {message}"
            );
        }
        other => panic!("expected a coded query error, got: {other:?}"),
    }
    assert_eq!(
        gate_resolves.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "one validation resolve plus one execution resolve per iteration; writer runs on iteration 1 execution"
    );

    let table = repo.get_table("orders").await.unwrap();
    let stream = table.list_stream(64);
    futures::pin_mut!(stream);
    let mut rows = Vec::new();
    while let Some(batch) = stream.next().await {
        rows.extend(batch.unwrap());
    }
    assert_eq!(
        rows.len(),
        1,
        "first iteration must remain durably committed"
    );
}

#[cfg(feature = "fjall")]
#[tokio::test(flavor = "current_thread")]
#[serial_test::serial]
async fn transactional_body_indeterminate_commit_stops_the_loop_with_wal_requires_reopen() {
    let tempdir = tempfile::TempDir::new().expect("tempdir");
    struct SegmentCapEnvGuard(Option<std::ffi::OsString>);
    impl Drop for SegmentCapEnvGuard {
        fn drop(&mut self) {
            if let Some(value) = self.0.take() {
                std::env::set_var("SHAMIR_WAL_SEGMENT_MAX_BYTES", value);
            } else {
                std::env::remove_var("SHAMIR_WAL_SEGMENT_MAX_BYTES");
            }
        }
    }
    let _segment_cap_env = SegmentCapEnvGuard(std::env::var_os("SHAMIR_WAL_SEGMENT_MAX_BYTES"));
    std::env::set_var("SHAMIR_WAL_SEGMENT_MAX_BYTES", "1");
    let repo = reopen_disk_repo(
        "fe_indeterminate",
        tempdir.path().join("repo"),
        vec![TableConfig::new("orders")],
    )
    .await;
    let resolver = TxTestResolver { repo: repo.clone() };
    let orders = order_ids_repo(&repo).await;

    let baseline = batch_req(
        0,
        true,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "orders",
                &[(orders.user_id, super::super::support::RowVal::Int(0))],
            ))),
        )],
    );
    let baseline_response = execute_batch(&baseline, &resolver, None, None, Actor::System, "test")
        .await
        .expect("baseline transaction must commit");
    let v0 = baseline_response
        .transaction
        .expect("baseline response must include transaction info")
        .commit_version
        .expect("baseline commit must have a version");

    let big = format!("fe-wal-{}", "p".repeat(512));
    // Keep the loop input within BatchLimits::default()'s 50-item cap; the
    // first transaction's forced WAL seal failure still exercises the
    // indeterminate-commit path and must stop subsequent iterations.
    let over: Vec<FilterValue> = (0..49)
        .map(|i| FilterValue::String(format!("{big}-{i:04}")))
        .collect();
    let mut body = insert_order_body(&orders);
    body.transactional = true;
    let fe = for_each_op(FilterValue::Array(over), body);
    let req = wrap_for_each(fe);

    let wal = repo.wal_group().await.unwrap();
    wal.arm_fail_next_seal_sync_for_test();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        execute_batch(&req, &resolver, None, None, Actor::System, "test"),
    )
    .await
    .expect("ForEach indeterminate execution must finish within 120 seconds");

    let err = result.expect_err("an indeterminate outcome must fail the loop");
    assert_eq!(
        err.code(),
        Some("wal_requires_reopen"),
        "the indeterminate outcome must map to the reopen disposition, got: {err:?}"
    );
    match err {
        crate::query::batch::BatchError::WalOutcomeUnknown { commit_version, .. } => {
            assert_eq!(
                commit_version,
                v0 + 1,
                "the indeterminate outcome must carry the exact attempted version"
            );
        }
        other => panic!("expected typed WalOutcomeUnknown error, got: {other:?}"),
    }

    let table = repo.get_table("orders").await.unwrap();
    let stream = table.list_stream(64);
    futures::pin_mut!(stream);
    let mut rows = Vec::new();
    while let Some(batch) = stream.next().await {
        rows.extend(batch.unwrap());
    }
    assert!(
        rows.len() <= 2,
        "only the baseline and iteration 0 may have inserted; later iterations must not run"
    );
}

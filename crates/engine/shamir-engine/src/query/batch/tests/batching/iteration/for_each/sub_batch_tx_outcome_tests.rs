#[cfg(feature = "fjall")]
use futures::StreamExt;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::batch::{BatchOp, IsolationLevel, TransactionStatus};
use shamir_types::access::Actor;

use super::super::support::{
    batch_req, entry, entry_silent, f_eq, insert_row_op, nav_field, nav_index, order_ids_repo,
    qref, read_all, read_where, sub_batch_entry, user_ids_repo, TxTestResolver,
};
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::TableConfig;
#[cfg(feature = "fjall")]
use crate::tx::tests::drain::truncation::truncation_tests::reopen_disk_repo;
use shamir_collections::new_map;
use shamir_query_types::write::UpdateOp;

/// Resolver: on the EXECUTION-phase resolve of `gate` it runs `writer` (a real
/// transactional batch), committing a concurrent update between the body's
/// recorded SELECT and the body's commit — the
/// `for_each_conflict_tests.rs::CommitConflictResolver` shape, aimed at a
/// `BatchOp::Batch` child instead of a loop body. `gate_resolves` 0 =
/// `validate_tables` (pre-execution), 1 = the body's stage-1 `g` resolve.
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

/// Count the rows durably present in `orders`.
#[cfg(feature = "fjall")]
async fn count_orders(repo: &RepoInstance) -> usize {
    let table = repo.get_table("orders").await.expect("orders table");
    let stream = table.list_stream(64);
    futures::pin_mut!(stream);
    let mut rows = Vec::new();
    while let Some(batch) = stream.next().await {
        rows.extend(batch.expect("orders rows decode"));
    }
    rows.len()
}

/// Seed the one `users` row the child's SELECT must record a version of.
fn seed_alice(users: &super::super::support::UserIds) -> shamir_query_types::batch::BatchRequest {
    batch_req(
        0,
        false,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[
                    (
                        users.name,
                        super::super::support::RowVal::Str("alice".into()),
                    ),
                    (
                        users.uid,
                        super::super::support::RowVal::Str("initial".into()),
                    ),
                ],
            ))),
        )],
    )
}

/// The concurrent writer: a transactional update that flips the seeded row's
/// `uid` field to `"rewritten"`.
fn writer_for(users: &super::super::support::UserIds) -> shamir_query_types::batch::BatchRequest {
    let mut set = new_map();
    set.insert(
        users.uid,
        shamir_query_types::write::DVal::String("rewritten".into()),
    );
    batch_req(
        1,
        true,
        vec![(
            0,
            entry_silent(BatchOp::Update(UpdateOp {
                update: TableRef::new("users"),
                where_clause: Some(f_eq(
                    users.name,
                    shamir_query_types::filter::FilterValue::String("alice".into()),
                )),
                set: shamir_query_types::write::DVal::Map(set),
                select: None,
                expected_version: None,
            })),
        )],
    )
}

/// Transactional Serializable child: SELECT the seeded row, then a gate read
/// in a later stage that runs the writer; the child's commit must detect it.
fn conflicting_child(
    users: &super::super::support::UserIds,
    probe: shamir_query_types::read::FieldId,
) -> shamir_query_types::batch::BatchRequest {
    let mut child = batch_req(
        2,
        true,
        vec![
            (0, entry(BatchOp::Read(read_all("users")))),
            (
                1,
                entry(BatchOp::Read(read_where(
                    "gate",
                    f_eq(probe, qref(0, vec![nav_index(0), nav_field(users.name)])),
                ))),
            ),
        ],
    );
    child.isolation = Some(IsolationLevel::Serializable);
    child
}

/// RED on the parent commit: `run_sub_batch_arm`'s non-tx arm used to keep
/// only `.results`, so an aborted transactional child commit looked like an
/// empty child value and the outer batch reported success.
#[tokio::test]
async fn transactional_sub_batch_aborted_commit_fails_the_container_not_empty_success() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![TableConfig::new("users"), TableConfig::new("gate")],
    )
    .await
    .unwrap();
    let tx_resolver = TxTestResolver { repo: repo.clone() };
    let users = user_ids_repo(&repo).await;
    let mut gate_dict = super::super::support::empty_scope();
    super::super::support::intern_ids_repo(&repo, "gate", &["probe"], &mut gate_dict).await;
    let probe = gate_dict.field("probe").unwrap();

    // Seed one visible row so the body's SELECT records a real version.
    let seed = seed_alice(&users);
    execute_batch(&seed, &tx_resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let writer = writer_for(&users);
    let child = conflicting_child(&users, probe);

    // Outer: a no-bind sub-batch over the conflicting child.
    let req = batch_req(3, false, vec![(0, sub_batch_entry(child))]);
    let resolver = CommitConflictResolver {
        repo: repo.clone(),
        gate_resolves: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        writer_resolve_index: 1,
        writer,
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("an aborted child commit must fail the container, not yield an empty value");
    assert_eq!(
        err.code(),
        Some("transaction_aborted"),
        "a sub-batch caller has no committed-prefix knowledge, so the retryable abort's own \
         code (tx_conflict) must never classify the request, got: {err:?}"
    );
    match &err {
        crate::query::batch::BatchError::QueryError { message, .. } => {
            assert!(
                // The abort's typed classification (TxConflict = 15) stays in the text.
                message.contains("fault tx_conflict (15)")
                    && message.contains("abort code tx_conflict"),
                "the abort cause must stay in the message, got: {message}"
            );
        }
        other => panic!("expected a coded query error, got: {other:?}"),
    }
}

#[cfg(feature = "fjall")]
struct SegmentCapEnvGuard(Option<std::ffi::OsString>);
#[cfg(feature = "fjall")]
impl Drop for SegmentCapEnvGuard {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            std::env::set_var("SHAMIR_WAL_SEGMENT_MAX_BYTES", value);
        } else {
            std::env::remove_var("SHAMIR_WAL_SEGMENT_MAX_BYTES");
        }
    }
}

/// RED on the parent commit: an indeterminate child commit used to return
/// `Ok` with an empty child value, so the outer batch's later alias ran and
/// no reopen-required error carried the attempted version.
#[cfg(feature = "fjall")]
#[tokio::test(flavor = "current_thread")]
#[serial_test::serial]
async fn transactional_sub_batch_indeterminate_commit_reports_typed_reopen_with_attempted_version()
{
    let tempdir = tempfile::TempDir::new().expect("tempdir");
    let _segment_cap_env = SegmentCapEnvGuard(std::env::var_os("SHAMIR_WAL_SEGMENT_MAX_BYTES"));
    std::env::set_var("SHAMIR_WAL_SEGMENT_MAX_BYTES", "1");
    let repo = reopen_disk_repo(
        "sub_batch_indeterminate",
        tempdir.path().join("repo"),
        vec![TableConfig::new("orders")],
    )
    .await;
    let resolver = TxTestResolver { repo: repo.clone() };
    let orders = order_ids_repo(&repo).await;

    // Baseline: one successful transactional commit pins the version clock.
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

    // Transactional child whose forced WAL seal failure leaves its commit
    // outcome indeterminate; the outer batch carries a later alias that must
    // never run once the child's outcome is unknown.
    // A literal insert: a body with an unbound `$param` would abort during
    // substitution and never reach the armed seal fault.
    let child = batch_req(
        1,
        true,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "orders",
                &[(orders.user_id, super::super::support::RowVal::Int(1))],
            ))),
        )],
    );
    let later = insert_row_op(
        "orders",
        &[(orders.user_id, super::super::support::RowVal::Int(9_999))],
    );
    let req = batch_req(
        2,
        false,
        vec![
            (0, sub_batch_entry(child)),
            (1, entry_silent(BatchOp::Insert(later))),
        ],
    );

    let wal = repo.wal_group().await.unwrap();
    wal.arm_fail_next_seal_sync_for_test();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        execute_batch(&req, &resolver, None, None, Actor::System, "test"),
    )
    .await
    .expect("SubBatch indeterminate execution must finish within 120 seconds");

    let err = result.expect_err("an indeterminate outcome must fail the container");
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

    let rows = count_orders(&repo).await;
    assert!(
        rows <= 2,
        "only the baseline and the child's attempted insert may exist; the outer batch's \
         'after' alias must never have run, got {rows} rows"
    );
}

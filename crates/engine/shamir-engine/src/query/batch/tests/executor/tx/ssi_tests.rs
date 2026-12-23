//! SSI (Serializable Snapshot Isolation) write-skew detection tests.
//!
//! Numeric FK form: field spellings are lowered through an interner-backed
//! `LocalFieldDictionary` built from the REAL `users`/`gate` interners, and
//! batch IDs are numeric (`u64`).

use std::rc::Rc;

use shamir_query_builder::batch::{Batch, Isolation};
use shamir_query_builder::query::Query;
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::write::{self, doc, FieldResolver, LocalFieldDictionary};
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_types::access::Actor;

use crate::query::batch::{
    execute_batch_unchecked as execute_batch, BatchRequest, BatchResolver, TableResolver,
};
use crate::query::TableRef;
use crate::table::TableManager;
use shamir_storage::error::DbResult;

use super::super::common::TxTestResolver;
use crate::query::batch::tests::executor::common::test_repo_scope;
use shamir_types::core::interner::TouchInd;

/// Local dictionary adapter for one table: touches every spelling the test
/// writes or reads against the table's REAL interner (`touch_ind` is
/// idempotent, so this only registers spellings the seed already interned)
/// and publishes them as a `LocalFieldDictionary` scope.
async fn interner_scope(
    repo: &crate::repo::RepoInstance,
    table: &str,
    fields: &[&str],
) -> Rc<dyn FieldResolver> {
    let tbl = repo.get_table(table).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in fields {
        let id = match interner.touch_ind(name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    tbl.interner().persist().await.unwrap();
    let dict: Rc<dyn FieldResolver> = Rc::new(dict);
    dict
}

/// Resolver for the I.1 write-skew test. Resolves tables from `repo`, and on
/// the execution-phase resolve of `gate_table` runs `writer_req` (a real
/// transactional batch) to completion, injecting a committed concurrent write
/// between the reader's recorded SELECT and its commit.
struct GateBarrierResolver {
    repo: crate::repo::RepoInstance,
    gate_table: String,
    /// Counts resolves of `gate_table`. Resolve 0 is `validate_tables`
    /// (pre-execution); resolve 1 is the execution-phase resolve of the
    /// stage-1 `g` op — the only one that fires the writer.
    gate_resolves: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    writer_req: BatchRequest,
}

#[async_trait::async_trait]
impl TableResolver for GateBarrierResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        if table_ref.table == self.gate_table {
            let n = self
                .gate_resolves
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // n == 0 → validate_tables; n == 1 → stage-1 execution resolve.
            if n == 1 {
                // The reader's SELECT (stage 0) has already recorded the
                // record at version 0. Now commit a concurrent writer.
                let writer_resolver = TxTestResolver {
                    repo: self.repo.clone(),
                };
                let resp = execute_batch(
                    &self.writer_req,
                    &writer_resolver,
                    None,
                    None,
                    Actor::System,
                    "test",
                )
                .await
                .expect("writer batch executes");
                let info = resp.transaction.expect("writer batch has transaction info");
                assert_eq!(
                    info.status,
                    TransactionStatus::Committed,
                    "writer batch must commit to bump the record version, got {:?}",
                    info
                );
            }
        }
        self.repo.get_table(&table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for GateBarrierResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        Ok(self.repo.core.clone())
    }
}

// ============================================================================
// Vector I.1 — SSI write-skew detected THROUGH the execute_batch wire path.
// ============================================================================

#[tokio::test]
async fn ssi_write_skew_detected_through_execute_batch() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![
            crate::table::TableConfig::new("users"),
            crate::table::TableConfig::new("gate"),
        ],
    )
    .await
    .unwrap();

    // Seed the record outside any tx — its tracked MVCC version is 0.
    let tbl = repo.get_table("users").await.unwrap();
    tbl.insert(&{
        let mut m = shamir_types::types::common::new_map_wc(2);
        let interner = tbl.interner().get().await.unwrap();
        let name_id = match interner.touch_ind("name").unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        let val_id = match interner.touch_ind("val").unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        tbl.interner().persist().await.unwrap();
        m.insert(
            shamir_types::core::interner::InternerKey::new(name_id),
            shamir_types::types::value::InnerValue::Str("alice".into()),
        );
        m.insert(
            shamir_types::core::interner::InternerKey::new(val_id),
            shamir_types::types::value::InnerValue::Str("initial".into()),
        );
        shamir_types::types::value::InnerValue::Map(m)
    })
    .await
    .unwrap();

    // Dictionary scopes bound to the real interners: `users` needs the
    // record fields; `gate` needs the probe filter field.
    let wire_scope = test_repo_scope(&repo, "main").await;
    let users = interner_scope(&repo, "users", &["name", "val"]).await;
    let gate = interner_scope(&repo, "gate", &["probe"]).await;

    // Writer batch — a real transactional batch that updates the record and
    // commits, bumping its version. Run by the gate resolver in the seam
    // between the reader's SELECT and the reader's commit.
    let mut wb = Batch::new();
    wb.id(1);
    wb.transactional();
    wb.try_update(
        "w",
        write::update("users")
            .scoped(Rc::clone(&users))
            .where_(
                shamir_query_builder::filter::eq(users.as_ref(), "name", "alice")
                    .expect("field must resolve"),
            )
            .set(doc().set("val", "rewritten").unwrap()),
    )
    .unwrap();
    let writer_req = {
        wb.scopes([wire_scope.clone()]);
        wb.build()
    };

    let resolver = GateBarrierResolver {
        repo: repo.clone(),
        gate_table: "gate".to_string(),
        gate_resolves: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        writer_req,
    };

    // Reader batch (Serializable): SELECT the record (stage 0, recorded), then
    // a gate read (stage 1, depends on `r`) whose resolve fires the writer.
    let mut rb = Batch::new();
    rb.id(2);
    rb.transactional();
    rb.isolation(Isolation::Serializable);
    let r = rb
        .try_query("r", Query::from("users").with_scope(Rc::clone(&users)))
        .expect("r query lowers in interner-backed test scope");
    rb.try_query(
        "g",
        Query::from("gate").with_scope(Rc::clone(&gate)).where_eq(
            "probe",
            r.first()
                .field(users.as_ref(), [NavStepInput::Key("name".to_string())])
                .expect("reference resolves in interner-backed test scope"),
        ),
    )
    .expect("g query lowers in interner-backed test scope");
    let reader_req = {
        rb.scopes([wire_scope.clone()]);
        rb.build()
    };

    let response = execute_batch(&reader_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Plan must have two stages: [r] then [g] (g depends on r).
    assert_eq!(
        response.execution_plan.len(),
        2,
        "reader plan must be two stages so the writer fires after the SELECT recorded; got {:?}",
        response.execution_plan
    );

    let info = response
        .transaction
        .expect("reader batch has transaction info");
    assert_eq!(
        info.status,
        TransactionStatus::Aborted,
        "reader's Serializable tx must abort: its recorded SELECT is now stale. \
         Got status={:?} reason={:?} — if Committed, the executor read did NOT \
         record into the read-set (the I.1 wire is missing).",
        info.status,
        info.reason
    );
    // The abort `reason` is typed as a `WireFault` surfaced from commit: a
    // Serializable read-set conflict classifies as `TxConflict` (numeric code
    // 15), and `abort_code` mirrors that stable code.
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::TxConflict)),
        "abort reason must be a typed WireFault surfaced from commit"
    );
    assert_eq!(
        info.abort_code,
        Some(WireFaultCode::TxConflict as u64),
        "abort_code must carry the commit-time conflict classification"
    );
}

/// Companion isolating the cause: SAME concurrent writer interleave, but the
/// reader batch does NOT select the record (only the gate read remains). With
/// nothing recorded into the read-set, the reader commits cleanly — proving
/// the conflict in the test above arises ONLY from the recorded SELECT, not
/// from the writer's commit alone.
#[tokio::test]
async fn ssi_write_skew_no_record_no_conflict_through_execute_batch() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![
            crate::table::TableConfig::new("users"),
            crate::table::TableConfig::new("gate"),
        ],
    )
    .await
    .unwrap();

    let tbl = repo.get_table("users").await.unwrap();
    tbl.insert(&shamir_types::types::value::InnerValue::Str(
        "initial".into(),
    ))
    .await
    .unwrap();

    let wire_scope = test_repo_scope(&repo, "main").await;
    let users = interner_scope(&repo, "users", &["name"]).await;
    let gate = interner_scope(&repo, "gate", &["probe"]).await;

    let mut wb = Batch::new();
    wb.id(1);
    wb.transactional();
    wb.try_insert(
        "w",
        write::insert("users").row(doc().set("name", "carol").unwrap()),
        &users,
    )
    .unwrap();
    let writer_req = {
        wb.scopes([wire_scope.clone()]);
        wb.build()
    };

    // Gate fires the writer on its first execution-phase resolve. With a
    // single-stage reader (no `r`), `gate` is resolved once by validate_tables
    // (n == 0) and once during execution (n == 1) — same trigger point.
    let resolver = GateBarrierResolver {
        repo: repo.clone(),
        gate_table: "gate".to_string(),
        gate_resolves: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        writer_req,
    };

    let mut rb = Batch::new();
    rb.id(2);
    rb.transactional();
    rb.isolation(Isolation::Serializable);
    rb.try_query("g", Query::from("gate").with_scope(Rc::clone(&gate)))
        .expect("g query lowers in interner-backed test scope");
    let reader_req = {
        rb.scopes([wire_scope.clone()]);
        rb.build()
    };

    let response = execute_batch(&reader_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let info = response
        .transaction
        .expect("reader batch has transaction info");
    assert_eq!(
        info.status,
        TransactionStatus::Committed,
        "with no recorded read, a concurrent writer must NOT conflict the reader; \
         got status={:?} reason={:?}",
        info.status,
        info.reason
    );
}

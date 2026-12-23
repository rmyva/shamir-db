//! Phase C1 — no-deadlock proof for `ValidatorDb`.
//!
//! These tests prove that a validator reading database state through
//! `ctx.db()` during an active write transaction does **not** deadlock.
//! The write path runs validators **before** staging/locking, so the
//! validator's reads on `tx.snapshot_version` never contend with the
//! tx's own (not-yet-acquired) write locks.
//!
//! Two scenarios are covered:
//! - **FK (cross-table)**: validator on table A reads table B via
//!   `exists_in` — independent table, independent lock space.
//! - **Unique (self-table)**: validator on table A reads table A via
//!   `exists_in_self` — same table, committed-only read path (no
//!   `acquire_pessimistic_read_lock`), so no self-deadlock.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use bytes::Bytes;
use shamir_query_builder::write::{doc, insert, LocalFieldDictionary};
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::TableRef;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::RecordKey;
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::TouchInd;
use shamir_types::record_view::{RecordRef, ScalarRef};
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::batch::BatchResolver;
use crate::repo::{RepoConfig, RepoInstance};
use crate::table::TableResolver;
use crate::table::{TableConfig, TableManager};
use shamir_engine_repo::repo_types::BoxRepoFactory;
use shamir_engine_validator::validator::{
    encode::Validation, record_fields::RecordFields, record_validator::RecordValidator,
    record_validator::ValidatorCtx, ValidatorBinding, ValidatorRegistry, WriteOp,
};

// ── Field-id helpers (§C compiled-id probe surface) ────────────────────────

/// Resolve (or intern) `name` on `tbl`'s repo interner into a wire [`FieldId`].
pub(crate) async fn field_id(tbl: &TableManager, name: &str) -> FieldId {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => FieldId::new(k.id()).unwrap(),
    }
}

/// Intern `names` on `tbl`'s repo interner (persisting the dictionary) and
/// return a [`LocalFieldDictionary`] scope for builder `build(scope)`
/// lowering. Shared with the `fk_probe` fixtures (same repo dictionary).
pub(crate) async fn dict_for(tbl: &TableManager, names: &[&str]) -> LocalFieldDictionary {
    let mut dict = LocalFieldDictionary::new();
    {
        let interner = tbl.interner().get().await.unwrap();
        for name in names {
            let id = match interner.touch_ind(name).unwrap() {
                TouchInd::Exists(k) | TouchInd::New(k) => FieldId::new(k.id()).unwrap(),
            };
            dict.touch(name, id).unwrap();
        }
    }
    tbl.interner().persist().await.unwrap();
    dict
}

// ── Test TableResolver ─────────────────────────────────────────────────────

/// Resolver backed by a single `RepoInstance` — resolves any table in it.
/// Injects the validator registry into every resolved table (mirrors
/// `DbTableResolver` in production).
pub(crate) struct TestResolver {
    pub(crate) repo: RepoInstance,
    validators: Arc<ValidatorRegistry>,
}

#[async_trait::async_trait]
impl TableResolver for TestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        let mut table = self.repo.get_table(&table_ref.table).await?;
        table.set_validator_registry(Arc::clone(&self.validators));
        Ok(table)
    }
}

#[async_trait::async_trait]
impl BatchResolver for TestResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        Ok(self.repo.core.clone())
    }
}

// ── Async validator that reads ctx.db() ────────────────────────────────────

/// A validator that exercises both `exists_in` (cross-table FK) and
/// `exists_in_self` (self-table unique) inside `validate()`.
///
/// Uses `tokio::time::timeout` internally so a deadlock surfaces as a
/// clean test failure rather than a hung nextest process.
struct DbReadingValidator {
    /// The FK target table (cross-table read; table names stay strings, §11).
    fk_table: String,
    /// The compiled field id to probe on the FK table.
    fk_field: FieldId,
    /// The compiled field id to probe on the self table (unique check).
    unique_field: FieldId,
    /// Shared record of each cross-table `exists_in` outcome: `Some(b)` when
    /// the probe completed with verdict `b`, `None` when it errored. Lets a
    /// test PROVE the FK probe actually resolved and read the target table
    /// (a discarded / `unwrap_or(false)` result would let a fail-open skip —
    /// e.g. no resolver attached — pass silently as "no deadlock").
    fk_probe_log: Arc<Mutex<Vec<Option<bool>>>>,
}

#[async_trait]
impl RecordValidator for DbReadingValidator {
    async fn validate(
        &self,
        new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        let Some(db) = ctx.db() else {
            // No DB handle — accept (fail-open).
            return Validation::accept();
        };
        let Some(record) = new else {
            return Validation::accept();
        };

        // Extract the FK field value from the record being written.
        let fk_value = match record.scalar(&[self.unique_field]) {
            Some(scalar) => scalar_to_query_value(&scalar),
            None => return Validation::accept(),
        };

        // Wrap in a timeout so a deadlock is caught cleanly.
        let probe = async {
            // 1. Cross-table FK read: check if the value exists in the
            //    referenced table. This reads a DIFFERENT table on the tx's
            //    snapshot — no write locks held on it.
            let fk_ref = TableRef::new(&self.fk_table);
            let fk_outcome = db.exists_in(&fk_ref, self.fk_field, &fk_value).await;
            self.fk_probe_log
                .lock()
                .expect("fk probe log mutex")
                .push(fk_outcome.ok());

            // 2. Self-table unique read: check if the value exists in the
            //    same table being written. This reads committed state only
            //    (no pessimistic lock on write-path keys).
            let _unique_exists = db
                .exists_in_self(self.unique_field, &fk_value, None)
                .await
                .unwrap_or(false);

            Ok::<(), shamir_storage::error::DbError>(())
        };

        match tokio::time::timeout(std::time::Duration::from_secs(5), probe).await {
            Ok(Ok(())) => Validation::accept(),
            Ok(Err(_)) => Validation::reject(),
            Err(_) => {
                // Timeout = deadlock.
                let mut v = Validation::reject();
                v.stop();
                v
            }
        }
    }
}

/// Convert a `ScalarRef` to a comparable `QueryValue`.
fn scalar_to_query_value(scalar: &shamir_types::record_view::ScalarRef<'_>) -> QueryValue {
    match scalar {
        ScalarRef::Null => QueryValue::Null,
        ScalarRef::Bool(b) => QueryValue::Bool(*b),
        ScalarRef::Int(i) => QueryValue::Int(*i),
        ScalarRef::F64(f) => QueryValue::F64(*f),
        ScalarRef::Str(s) => QueryValue::Str((*s).to_string()),
        ScalarRef::Bin(b) => QueryValue::Bin(b.to_vec()),
    }
}

// ── Test setup ─────────────────────────────────────────────────────────────

/// Build a repo with two tables (`child` and `parent`), a `DbReadingValidator`
/// bound to `child`, and return the resolver + table handles.
pub(crate) async fn setup() -> (TestResolver, TableManager) {
    let (resolver, child, _probe_log) = setup_with_fk_probe_log().await;
    (resolver, child)
}

/// Like [`setup`], but also returns the shared cross-table FK probe log the
/// bound [`DbReadingValidator`] appends every `exists_in` outcome to.
pub(crate) async fn setup_with_fk_probe_log(
) -> (TestResolver, TableManager, Arc<Mutex<Vec<Option<bool>>>>) {
    let probe_log = Arc::new(Mutex::new(Vec::new()));
    let log_for_validator = Arc::clone(&probe_log);
    let (resolver, child) = setup_with_validator(move |_uid, ref_id| {
        Arc::new(DbReadingValidator {
            fk_table: "parent".to_string(),
            fk_field: ref_id,
            unique_field: ref_id,
            fk_probe_log: Arc::clone(&log_for_validator),
        })
    })
    .await;
    (resolver, child, probe_log)
}

pub(crate) async fn setup_with_validator(
    make: impl FnOnce(FieldId, FieldId) -> Arc<dyn RecordValidator>,
) -> (TestResolver, TableManager) {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![
            TableConfig::new("parent").with_indexes(),
            TableConfig::new("child"),
        ],
    };
    let repo = RepoInstance::from_factory(
        repo_config.name.clone(),
        repo_config.factory,
        repo_config.tables,
    )
    .await
    .unwrap();

    let reg = Arc::new(ValidatorRegistry::new());
    let validator_id = shamir_types::types::record_id::RecordId::system("db_reading_val");
    // Compiled field ids (§C): the probe/scalar surfaces take wire `FieldId`s.
    // Resolve child straight from the repo (the registry is not wired into a
    // resolver yet); child and parent share the repo's Arc-shared interner, so
    // ids minted here are valid for BOTH tables' dictionaries.
    let child = repo.get_table("child").await.unwrap();
    let uid = field_id(&child, "uid").await;
    let ref_id = field_id(&child, "ref_id").await;
    child.interner().persist().await.unwrap();
    reg.register(validator_id, "db_reading_val", make(uid, ref_id))
        .unwrap();

    let resolver = TestResolver {
        repo,
        validators: Arc::clone(&reg),
    };
    // Resolve child through the resolver so it picks up the registry, then bind the
    // validator on THAT instance. Persisting the binding to the info store after the table
    // was already opened (the previous setup) never reached the open table's in-memory
    // snapshot, so no validator ever ran in these tests.
    let child = resolver.resolve(&TableRef::new("child")).await.unwrap();
    child
        .add_validator_binding(ValidatorBinding {
            validator_id,
            ops: smallvec::smallvec![WriteOp::Insert],
            priority: 1000,
        })
        .await
        .unwrap();
    (resolver, child)
}

pub(crate) struct FinalStateFkValidator {
    /// Compiled id of the `uid` field probed on `parent`.
    uid: FieldId,
}

/// `setup_with_validator` factory bound to a [`FinalStateFkValidator`].
pub(crate) async fn setup_final_state() -> (TestResolver, TableManager) {
    setup_with_validator(|uid, _ref_id| Arc::new(FinalStateFkValidator { uid })).await
}

#[async_trait]
impl RecordValidator for FinalStateFkValidator {
    async fn validate(
        &self,
        new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        let Some(db) = ctx.db() else {
            return Validation::reject();
        };
        let Some(value) = new.and_then(|row| row.scalar(&[self.uid])) else {
            return Validation::reject();
        };
        match db
            .exists_in(
                &TableRef::new("parent"),
                self.uid,
                &scalar_to_query_value(&value),
            )
            .await
        {
            Ok(true) => Validation::accept(),
            Ok(false) => {
                // Distinct FK classification: a definite FK failure keeps the
                // dedicated `FkViolation` wire code (numeric 8 on the wire).
                let mut v = Validation::accept();
                v.error(WireFaultCode::FkViolation);
                v
            }
            Err(_) => Validation::reject(),
        }
    }
}

#[tokio::test]
async fn fk_final_staged_state_matrix() {
    let mut accepted_wrongly: Vec<String> = Vec::new();
    for indexed in [false, true] {
        for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
            for scenario in ["delete", "update_old", "update_new", "insert"] {
                let (resolver, child) = setup_final_state().await;
                let parent = resolver.resolve(&TableRef::new("parent")).await.unwrap();
                if indexed {
                    parent.create_index("parent_uid", &["uid"]).await.unwrap();
                }
                // Builder lowering scope: `uid`/`ref_id` were interned on the
                // repo-shared dictionary by `setup_with_validator`.
                let scope = dict_for(&child, &["uid", "ref_id"]).await;
                let parent_id = if scenario == "insert" {
                    None
                } else {
                    let op = insert("parent")
                        .row(doc().set("uid", 1i64).unwrap())
                        .build(&scope)
                        .unwrap();
                    let (mut seed, seed_guard) = resolver
                        .repo
                        .begin_tx(IsolationLevel::Snapshot)
                        .await
                        .unwrap();
                    let result = parent
                        .execute_insert_tx(
                            &op,
                            &mut seed,
                            true,
                            None,
                            &shamir_types::access::Actor::System,
                            0u64,
                        )
                        .await
                        .unwrap();
                    assert_eq!(result.affected, 1);
                    let id = result.records[0].id.unwrap();
                    resolver.repo.commit_tx(seed).await.unwrap();
                    drop(seed_guard);
                    Some(id)
                };
                if indexed {
                    let interner = parent.interner().get().await.unwrap();
                    let key = interner.get_ind("uid").unwrap();
                    let name = parent.find_single_field_index(&[key.id()]).unwrap();
                    let ids = parent
                        .index_manager_ref()
                        .lookup_by_index(name, &[InnerValue::Int(1)])
                        .await
                        .unwrap()
                        .unwrap();
                    if let Some(id) = parent_id {
                        assert_eq!(ids.as_ref(), &[id]);
                    } else {
                        assert!(ids.is_empty());
                    }
                }
                let (mut tx, guard) = resolver.repo.begin_tx(isolation).await.unwrap();
                // The interner must not grow while the scenario mutates the
                // parent (the pre-migration assertion that `uid` stayed
                // un-interned no longer holds: setup interns it up front).
                let interner_len = parent.interner().get().await.unwrap().len();
                match scenario {
                    "delete" => {
                        assert!(parent
                            .delete_tx(parent_id.unwrap(), Some(&mut tx))
                            .await
                            .unwrap());
                    }
                    "update_old" | "update_new" => {
                        let interner = parent.interner().get().await.unwrap();
                        let key = interner.get_ind("uid").unwrap();
                        let mut fields = new_map();
                        fields.insert(key, InnerValue::Int(2));
                        assert!(parent
                            .update_tx(parent_id.unwrap(), &InnerValue::Map(fields), Some(&mut tx))
                            .await
                            .unwrap());
                    }
                    "insert" => {
                        let op = insert("parent")
                            .row(doc().set("uid", 1i64).unwrap())
                            .build(&scope)
                            .unwrap();
                        let result = parent
                            .execute_insert_tx(
                                &op,
                                &mut tx,
                                true,
                                None,
                                &shamir_types::access::Actor::System,
                                0u64,
                            )
                            .await
                            .unwrap();
                        assert_eq!(result.affected, 1);
                        if !indexed {
                            assert_eq!(
                                parent.interner().get().await.unwrap().len(),
                                interner_len,
                                "an ID-keyed insert must not intern any field name"
                            );
                        }
                    }
                    _ => unreachable!(),
                }
                let uid = if scenario == "update_new" { 2i64 } else { 1i64 };
                let op = insert("child")
                    .row(doc().set("uid", uid).unwrap())
                    .build(&scope)
                    .unwrap();
                let result = child
                    .execute_insert_tx(
                        &op,
                        &mut tx,
                        true,
                        Some(&resolver),
                        &shamir_types::access::Actor::System,
                        0u64,
                    )
                    .await;
                if scenario == "delete" || scenario == "update_old" {
                    // Collect every wrong cell instead of stopping at the first one.
                    let cell =
                        format!("indexed={indexed}, isolation={isolation:?}, scenario={scenario}");
                    match result {
                        Ok(written) => accepted_wrongly.push(format!(
                            "{cell}: a removed or replaced parent satisfied the FK \
                             (parent_id={parent_id:?}, staged parent ops={:?}, written={written:?})",
                            tx.write_set
                                .get(&parent.table_token())
                                .map(|staging| staging.iter_ops().count())
                        )),
                        Err(err) => {
                            assert!(
                                matches!(&err, DbError::ValidatorRejected(faults) if faults.len() == 1 && faults[0].code == 8),
                                "{cell}: {err:?}"
                            );
                            assert!(!tx.write_set.contains_key(&child.table_token()));
                        }
                    }
                    drop(tx);
                    drop(guard);
                    continue;
                }
                let result = result.unwrap();
                assert_eq!(result.affected, 1);
                assert_eq!(result.records.len(), 1);
                let child_id = result.records[0].id.unwrap();
                resolver.repo.commit_tx(tx).await.unwrap();
                drop(guard);
                let (read_tx, read_guard) = resolver.repo.begin_tx(isolation).await.unwrap();
                let row = child.read_one_tx(child_id, Some(&read_tx)).await.unwrap();
                let interner = child.interner().get().await.unwrap();
                let key = interner.get_ind("uid").unwrap();
                assert!(matches!(
                    row.scalar_at(std::slice::from_ref(&key)),
                    Some(shamir_types::record_view::ScalarRef::Int(actual)) if actual == uid
                ));
                let uid_id = field_id(&parent, "uid").await;
                let db = shamir_engine_table::validator_bound::validator_db::ValidatorDb::new(
                    &read_tx,
                    &child,
                    Some(&resolver),
                );
                assert!(db
                    .exists_in(&TableRef::new("parent"), uid_id, &QueryValue::Int(uid))
                    .await
                    .unwrap());
                if scenario == "update_new" {
                    assert!(!db
                        .exists_in(&TableRef::new("parent"), uid_id, &QueryValue::Int(1))
                        .await
                        .unwrap());
                }
                drop(read_tx);
                drop(read_guard);
            }
        }
    }
    assert!(
        accepted_wrongly.is_empty(),
        "final-state FK violations were accepted:\n{}",
        accepted_wrongly.join("\n")
    );
}

/// Control for the matrix above: with NO parent row at all the FK validator must reject
/// the child insert. If this fails, the validator is not bound/run by `execute_insert_tx`
/// in this harness and the matrix proves nothing.
#[tokio::test]
async fn fk_control_missing_parent_is_rejected_through_execute_insert_tx() {
    for indexed in [false, true] {
        let (resolver, child) = setup_final_state().await;
        if indexed {
            let parent = resolver.resolve(&TableRef::new("parent")).await.unwrap();
            parent.create_index("parent_uid", &["uid"]).await.unwrap();
        }
        let (mut tx, guard) = resolver
            .repo
            .begin_tx(IsolationLevel::Snapshot)
            .await
            .unwrap();
        let op = insert("child")
            .row(doc().set("uid", 1i64).unwrap())
            .build(&dict_for(&child, &["uid"]).await)
            .unwrap();
        let result = child
            .execute_insert_tx(
                &op,
                &mut tx,
                true,
                Some(&resolver),
                &shamir_types::access::Actor::System,
                0u64,
            )
            .await;
        let err = result.expect_err(&format!(
            "indexed={indexed}: a child without any parent must be rejected (validator not run?)"
        ));
        assert!(
            matches!(&err, DbError::ValidatorRejected(faults) if faults.len() == 1 && faults[0].code == 8),
            "indexed={indexed}: {err:?}"
        );
        drop(tx);
        drop(guard);
    }
}

#[tokio::test]
async fn fk_staged_corrupt_parent_fails_closed() {
    for indexed in [false, true] {
        let (resolver, child) = setup_final_state().await;
        let parent = resolver.resolve(&TableRef::new("parent")).await.unwrap();
        let interner = parent.interner().get().await.unwrap();
        let key = interner.touch_ind("uid").unwrap().into_key();
        parent.interner().persist().await.unwrap();
        let uid_id = FieldId::new(key.id()).unwrap();
        let mut fields = new_map();
        fields.insert(key, InnerValue::Int(1));
        let id = parent.insert(&InnerValue::Map(fields)).await.unwrap();
        if indexed {
            parent.create_index("parent_uid", &["uid"]).await.unwrap();
        }
        let (mut tx, guard) = resolver
            .repo
            .begin_tx(IsolationLevel::Snapshot)
            .await
            .unwrap();
        assert!(parent.delete_tx(id, Some(&mut tx)).await.unwrap());
        tx.write_set.get_mut(&parent.table_token()).unwrap().set(
            RecordKey::from_slice(id.as_bytes()),
            Bytes::from_static(b"\xc4"),
        );
        let db = shamir_engine_table::validator_bound::validator_db::ValidatorDb::new(
            &tx,
            &child,
            Some(&resolver),
        );
        let err = db
            .exists_in(&TableRef::new("parent"), uid_id, &QueryValue::Int(1))
            .await
            .expect_err("corrupt staged bytes must not satisfy a committed index hit");
        assert!(
            matches!(err, DbError::Codec(_)),
            "unexpected error: {err:?}"
        );
        drop(tx);
        drop(guard);
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────

/// Insert into `child` while a validator reads both `parent` (FK) and
/// `child` (unique) through `ctx.db()`. The write must complete without
/// deadlocking. nextest's per-test timeout (default 60s) is the backstop.
#[tokio::test]
async fn validator_db_no_deadlock_cross_and_self_read() {
    let (resolver, child, fk_probe_log) = setup_with_fk_probe_log().await;

    // Pre-populate the parent table with a referenced row.
    let parent = resolver.resolve(&TableRef::new("parent")).await.unwrap();
    let parent_scope = dict_for(&parent, &["ref_id", "name"]).await;
    let parent_op = insert("parent")
        .row(
            doc()
                .set("ref_id", 42i64)
                .unwrap()
                .set("name", "alpha")
                .unwrap(),
        )
        .build(&parent_scope)
        .unwrap();

    let (mut parent_tx, _guard) = resolver
        .repo
        .begin_tx(IsolationLevel::Snapshot)
        .await
        .unwrap();
    parent_tx.set_implicit(true);
    parent
        .execute_insert_tx(
            &parent_op,
            &mut parent_tx,
            false,
            None,
            &shamir_types::access::Actor::System,
            0u64,
        )
        .await
        .unwrap();
    resolver.repo.commit_tx(parent_tx).await.unwrap();

    let child_scope = dict_for(&child, &["ref_id"]).await;
    let child_op = insert("child")
        .row(doc().set("ref_id", 42i64).unwrap())
        .build(&child_scope)
        .unwrap();

    let (mut child_tx, _child_guard) = resolver
        .repo
        .begin_tx(IsolationLevel::Snapshot)
        .await
        .unwrap();
    child_tx.set_implicit(true);

    // This is the critical call: it runs the validator, which reads via
    // ctx.db(). The cross-table FK probe needs the resolver to be PLUMBED
    // through (production validator_db.rs `exists_in` fails open with
    // `Ok(false)` — never touching the repo — when `resolver` is `None`),
    // so pass `Some(&resolver)` exactly as the real batch path does; the
    // `TestResolver::resolve` repo lookup then hands the probe the actual
    // parent table. If there's a re-entrancy deadlock, this future never
    // completes and the bounded timeout below catches it.
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        child.execute_insert_tx(
            &child_op,
            &mut child_tx,
            false,
            Some(&resolver),
            &shamir_types::access::Actor::System,
            0u64,
        ),
    )
    .await;

    // The write must complete (Ok or Err — but NOT timeout).
    assert!(
        result.is_ok(),
        "execute_insert_tx DEADLOCKED (timed out after 10s) — validator DB read re-entered the write pipeline"
    );
    let inner = result.unwrap();
    assert!(
        inner.is_ok(),
        "execute_insert_tx failed (non-deadlock): {:?}",
        inner.err()
    );
    // The write must have actually staged exactly its one row.
    let write_result = inner.unwrap();
    assert_eq!(
        write_result.affected, 1,
        "the child insert must affect exactly its one row"
    );

    // The FK probe must have actually READ the parent table through the
    // resolver (not failed open) and found the pre-committed ref_id=42 row.
    let probes = fk_probe_log.lock().expect("fk probe log mutex").clone();
    assert!(
        probes.contains(&Some(true)),
        "the cross-table FK probe must resolve + read the parent table and \
         find the referenced row (probe outcomes observed: {probes:?})"
    );

    // Clean up.
    resolver.repo.commit_tx(child_tx).await.unwrap();
}

/// FG-3: cross-table FK read-your-own-writes. Insert BOTH the parent row
/// AND the referencing child row in the SAME transaction (parent not yet
/// committed when the child's FK validator fires). Before the FG-3 fix,
/// `ValidatorDb::exists_in`/`exists_in_table` read only the committed store
/// (`target.list_stream` + the committed index) — a same-tx staged parent
/// insert was invisible to it, and the child insert would wrongly reject
/// with an `fk_violation`. After the fix, `exists_in_table` also probes
/// `tx.write_set` for the resolved TARGET table (here, `parent`), so the
/// staged-but-uncommitted parent row is found and the FK check passes.
#[tokio::test]
async fn validator_db_fk_sees_staged_parent_in_same_tx() {
    let (resolver, child) = setup().await;

    let (mut tx, _guard) = resolver
        .repo
        .begin_tx(IsolationLevel::Snapshot)
        .await
        .unwrap();
    tx.set_implicit(true);

    // Stage the parent row — NOT committed yet.
    let parent = resolver.resolve(&TableRef::new("parent")).await.unwrap();
    let parent_scope = dict_for(&parent, &["ref_id", "name"]).await;
    let parent_op = insert("parent")
        .row(
            doc()
                .set("ref_id", 7i64)
                .unwrap()
                .set("name", "beta")
                .unwrap(),
        )
        .build(&parent_scope)
        .unwrap();
    parent
        .execute_insert_tx(
            &parent_op,
            &mut tx,
            false,
            None,
            &shamir_types::access::Actor::System,
            0u64,
        )
        .await
        .unwrap();

    // Stage the child row referencing the just-staged (uncommitted) parent,
    // in the SAME tx. The `DbReadingValidator` bound to `child` calls
    // `db.exists_in(parent, "ref_id", 7)` — this must see the staged parent
    // row and accept the write, since `unwrap_or(false)` in the validator
    // would otherwise mask a real FK read failure as silent success. To
    // prove the fix precisely (not just "insert succeeded"), assert
    // `exists_in` directly via a fresh `ValidatorDb` built on the SAME tx.
    let ref_id_id = field_id(&parent, "ref_id").await;
    let vdb = shamir_engine_table::validator_bound::validator_db::ValidatorDb::new(
        &tx,
        &child,
        Some(&resolver),
    );
    let found = vdb
        .exists_in(&TableRef::new("parent"), ref_id_id, &QueryValue::Int(7))
        .await
        .unwrap();
    assert!(
        found,
        "FK cross-table check must see this tx's OWN staged (uncommitted) parent row"
    );

    // A DIFFERENT, concurrent tx must NOT see the staged parent — isolation
    // must hold for the cross-table staged-probe exactly as it does for the
    // self-table one.
    let other_tx = shamir_tx::TxContext::new(
        shamir_tx::TxId::new(999),
        0,
        tx.snapshot_version,
        IsolationLevel::Snapshot,
    );
    let vdb_other = shamir_engine_table::validator_bound::validator_db::ValidatorDb::new(
        &other_tx,
        &child,
        Some(&resolver),
    );
    let found_other = vdb_other
        .exists_in(&TableRef::new("parent"), ref_id_id, &QueryValue::Int(7))
        .await
        .unwrap();
    assert!(
        !found_other,
        "a DIFFERENT, concurrent tx must NOT see tx A's staged-but-uncommitted parent row"
    );

    resolver.repo.commit_tx(tx).await.unwrap();
}

// ── Audit group 25 / defect 1: unindexed FK full-scan fallback ────────────
//
// `exists_in_table` falls back to a full committed-table scan when the
// referenced field has no single-field index. Called once PER CHILD ROW
// from `SchemaValidator::validate`'s per-record FK check, an M-row batch
// write against an unindexed parent field pays O(M x parent_rows). The
// fix landed here is a `log::warn!` naming the hazard (see
// `ValidatorDb::exists_in_table`'s doc for why a true semi-join or a
// DDL-time refusal were rejected as out-of-scope/too risky for this fix).
// These tests prove: (1) the scan's accept/reject decision stays correct
// for MULTIPLE distinct child values, not just fewer scans; (2) the
// warning genuinely fires on that path.

/// Simple in-memory log sink for test assertions — mirrors
/// `query::batch::tests::watchdog_tests::TestLogSink`.
#[derive(Clone)]
struct TestLogSink {
    logs: Arc<Mutex<Vec<String>>>,
}

impl TestLogSink {
    fn new() -> Self {
        Self {
            logs: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn contains(&self, pattern: &str) -> bool {
        self.logs
            .lock()
            .unwrap()
            .iter()
            .any(|log| log.contains(pattern))
    }
}

impl log::Log for TestLogSink {
    fn enabled(&self, _metadata: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let msg = format!("[{}] {}", record.level(), record.args());
        self.logs.lock().unwrap().push(msg);
    }

    fn flush(&self) {}
}

/// Insert `rows` (each `(ref_id, name)`) into `parent` as one committed tx.
async fn insert_parent_rows(resolver: &TestResolver, rows: &[(i64, &str)]) {
    let parent = resolver.resolve(&TableRef::new("parent")).await.unwrap();
    let (mut tx, _guard) = resolver
        .repo
        .begin_tx(IsolationLevel::Snapshot)
        .await
        .unwrap();
    tx.set_implicit(true);
    let scope = dict_for(&parent, &["ref_id", "name"]).await;
    for (ref_id, name) in rows {
        let op = insert("parent")
            .row(
                doc()
                    .set("ref_id", *ref_id)
                    .unwrap()
                    .set("name", *name)
                    .unwrap(),
            )
            .build(&scope)
            .unwrap();
        parent
            .execute_insert_tx(
                &op,
                &mut tx,
                false,
                None,
                &shamir_types::access::Actor::System,
                0u64,
            )
            .await
            .unwrap();
    }
    resolver.repo.commit_tx(tx).await.unwrap();
}

/// `parent` has no index on `ref_id` (matches `setup()`'s plain
/// `TableConfig::new`), so every probe below exercises the full-scan
/// fallback path. Several child rows each probe a DIFFERENT FK value
/// against the SAME unindexed field — some present, some absent — proving
/// the scan's accept/reject decision is correct for every one of them, not
/// just that fewer scans happen.
#[tokio::test]
async fn fk_multi_child_rows_unindexed_parent_correct_decisions() {
    let (resolver, child) = setup().await;
    insert_parent_rows(&resolver, &[(10, "a"), (20, "b"), (30, "c")]).await;
    let parent = resolver.resolve(&TableRef::new("parent")).await.unwrap();
    let ref_id_id = field_id(&parent, "ref_id").await;

    let (probe_tx, _guard) = resolver
        .repo
        .begin_tx(IsolationLevel::Snapshot)
        .await
        .unwrap();
    let vdb = shamir_engine_table::validator_bound::validator_db::ValidatorDb::new(
        &probe_tx,
        &child,
        Some(&resolver),
    );

    // Simulates M "child rows" in one batch, each probing a different FK
    // value against the SAME unindexed parent field.
    for (ref_id, expect_found) in [
        (10i64, true),
        (20, true),
        (30, true),
        (40, false),
        (50, false),
    ] {
        let found = vdb
            .exists_in(
                &TableRef::new("parent"),
                ref_id_id,
                &QueryValue::Int(ref_id),
            )
            .await
            .unwrap();
        assert_eq!(
            found, expect_found,
            "ref_id={ref_id}: expected found={expect_found}, got {found}"
        );
    }
}

/// The full-scan fallback (no single-field index on the FK's referenced
/// field) must log a warning naming the hazard, so it is actionable instead
/// of a silent perf cliff.
#[tokio::test]
async fn fk_unindexed_field_scan_logs_warning() {
    let log_sink = TestLogSink::new();
    // `log::set_boxed_logger` is process-global and can only succeed once;
    // nextest runs each test in its own process, so this is safe here (same
    // pattern as `query::batch::tests::watchdog_tests`).
    let _ = log::set_boxed_logger(Box::new(log_sink.clone()));
    log::set_max_level(log::LevelFilter::Warn);

    let (resolver, child) = setup().await;
    insert_parent_rows(&resolver, &[(1, "only")]).await;

    let ref_id_id = field_id(&child, "ref_id").await;
    let (probe_tx, _guard) = resolver
        .repo
        .begin_tx(IsolationLevel::Snapshot)
        .await
        .unwrap();
    let vdb = shamir_engine_table::validator_bound::validator_db::ValidatorDb::new(
        &probe_tx,
        &child,
        Some(&resolver),
    );

    let found = vdb
        .exists_in(&TableRef::new("parent"), ref_id_id, &QueryValue::Int(1))
        .await
        .unwrap();
    assert!(found, "sanity: the referenced value does exist");

    assert!(
        log_sink.contains("no single-field index"),
        "expected a warning naming the unindexed FK field; got: {:?}",
        log_sink.logs.lock().unwrap()
    );
}

// ── L4-RV-ENGINE-3C71057D — batch-scoped FK parent-membership cache tests ─
// Moved to `fk_probe/fk_batch_cache_tests.rs` (layout ratchet).

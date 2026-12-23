//! End-to-end proof of **sequenced writes / optimistic CAS by prev-hash**
//! (Phase 3a, #160) — the "BEFORE-half" of the record lifecycle.
//!
//! A write to a key is accepted only when the hash the writer presents
//! (`_prev_hash`) equals the canonical hash of the *current* stored version.
//! This is optimistic concurrency / a "blockchain ordering" of writes: a
//! stale writer who based its update on version v1 is rejected once the row
//! has already advanced to v2.
//!
//! # CAS validator mechanism
//!
//! No WASM toolchain is required. We first materialise a real validator
//! catalogue entry via `create_validator_from_wasm` (minimal `(module)`), then
//! swap the live registry artifact for a native [`RecordValidator`]
//! (`CasValidator`) through the additive
//! `ValidatorRegistry::replace_artifact`. Bindings created by `bind_validator`
//! are preserved across the swap. The native validator accesses `record` /
//! `old_record` via `&dyn RecordFields` by name — no Params or ShamirFunction
//! overhead.
//!
//! The validator and the test compute the expected hash through the **same**
//! `shamir_funclib::canonical::canonical_hash` over a string-keyed
//! `QueryValue`, so the two sides agree bit-for-bit. Records use string fields
//! only, so the msgpack read-back round-trips to the identical `QueryValue` the
//! validator hashes.

use std::sync::Arc;

use async_trait::async_trait;
use shamir_types::mpack;

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::validator::WriteOp;
use shamir_db::query::batch::BatchRequest;
use shamir_db::ShamirDb;
use shamir_engine::validator::{RecordFields, RecordValidator, Validation, ValidatorCtx};
use shamir_funclib::canonical::{canonical_hash, PREV_HASH_FIELD};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter::eq;
use shamir_query_builder::write::{doc, insert, update};
use shamir_query_builder::Query;
use shamir_query_types::read::{FieldId, IdPath, OpSlot};
use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::value::QueryValue;

use crate::scope_util::{field_scope, RepoScope};

// ═══════════════════════════════════════════════════════════════════════
// The native CAS validator
// ═══════════════════════════════════════════════════════════════════════

/// Optimistic-concurrency validator: a write is accepted only when the
/// `_prev_hash` it carries matches the canonical hash of the current
/// (`old_record`) version.
///
/// Implements [`RecordValidator`] directly — no `ShamirFunction` overhead.
struct CasValidator(FieldId);

impl CasValidator {
    /// Build a stale-rejection `Validation` (numeric FK1: field faults carry
    /// the repo slot, an `IdPath` and a `WireFaultCode`).
    fn stale(&self) -> Validation {
        let mut v = Validation::accept();
        let path = IdPath::new(vec![self.0]).expect("single-segment IdPath");
        v.field_error(0, &path, WireFaultCode::Validation);
        v
    }
}

#[async_trait]
impl RecordValidator for CasValidator {
    async fn validate(
        &self,
        new: Option<&dyn RecordFields>,
        old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        // The presented prev-hash from the new record (None = absent/null).
        let presented = new.and_then(|f| f.str(&[self.0])).map(str::to_owned);

        // The materialized old record as QueryValue for canonical_hash.
        let old_qv = old.map(|f| f.to_query_value().unwrap());

        match (old_qv, presented) {
            // No prior version and no prev-hash asserted → first write, accept.
            (None, None) => Validation::accept(),
            // Prior version exists: the presented hash must match its content.
            (Some(old_val), Some(p)) => {
                // canonical_hash excludes the top-level _prev_hash, so it hashes
                // the *content* of the current version — exactly what the writer
                // must have based its update on.
                let current = canonical_hash(&old_val).expect("canonical hash serialization");
                // Non-secret content hashes; a plain compare is fine (no
                // timing-attack surface — anyone holding the record can
                // recompute the hash).
                if current == p {
                    Validation::accept()
                } else {
                    self.stale()
                }
            }
            // A prior version exists but no prev-hash was asserted → stale.
            (Some(_), None) => self.stale(),
            // No prior version but prev-hash was asserted → stale.
            (None, Some(_)) => self.stale(),
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
// Setup helpers
// ═══════════════════════════════════════════════════════════════════════

/// In-memory ShamirDb with `testdb/main/docs`.
async fn setup_db() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("docs"));
    db.add_repo("testdb", repo_config).await.unwrap();
    db
}

/// Create the native CAS validator bound to `docs` on Update. `scope`
/// supplies the numeric id of `_prev_hash` (FK1: validators read by
/// `FieldId`, no spellings on the typed path).
async fn bind_cas_validator(db: &ShamirDb, scope: &RepoScope) {
    let empty_wasm = wat::parse_str(
        r#"
        (module
            (memory (export "memory") 1)
            (func (export "shamir_alloc") (param i32) (result i32) i32.const 0)
            (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0))
        "#,
    )
    .unwrap();
    let id = db
        .create_validator_from_wasm("v_cas", &empty_wasm, false)
        .await
        .unwrap();

    // Swap the live artifact for the native CAS validator (bindings preserved).
    let prev_hash_id = scope
        .resolver
        .field(PREV_HASH_FIELD)
        .expect("fixture dictionary knows _prev_hash");
    let swapped = db
        .validators()
        .replace_artifact(&id, Arc::new(CasValidator(prev_hash_id)));
    assert!(swapped, "replace_artifact must find the freshly-created id");

    db.bind_validator(
        "testdb",
        "main",
        "docs",
        "v_cas",
        vec![WriteOp::Update],
        1500,
    )
    .await
    .unwrap();
}

/// Resolver + wire scope for the `docs` fields used in this file (FK1
/// numeric wire: `_prev_hash` is lowered through the dictionary too).
async fn docs_scope(db: &ShamirDb) -> RepoScope {
    field_scope(db, "testdb", "main", &["key", "body", "_prev_hash"]).await
}

/// Insert one record into `docs` (string fields only).
fn insert_request(id: u64, record: QueryValue, scope: &RepoScope) -> BatchRequest {
    let mut d = doc();
    let QueryValue::Map(entries) = record else {
        panic!("insert row payload must be a map")
    };
    for (k, v) in &entries {
        d = d.set(k, v.clone()).unwrap();
    }
    let mut b = Batch::new();
    b.id(id);
    b.scopes([scope.scope.clone()]);
    b.try_insert("ins", insert("docs").row(d), scope.resolver.as_ref())
        .unwrap();
    b.try_build().expect("batch request encoding")
}

/// Update the single `docs` row matched by `key`, applying `set`.
fn update_request(id: u64, key: &str, set: QueryValue, scope: &RepoScope) -> BatchRequest {
    let mut d = doc();
    let QueryValue::Map(entries) = set else {
        panic!("update set payload must be a map")
    };
    for (k, v) in &entries {
        d = d.set(k, v.clone()).unwrap();
    }
    let mut b = Batch::new();
    b.id(id);
    b.scopes([scope.scope.clone()]);
    b.try_update(
        "upd",
        update("docs")
            .scoped(scope.resolver.clone())
            .where_(eq(scope.resolver.as_ref(), "key", key).unwrap())
            .set(d),
    )
    .unwrap();
    b.try_build().expect("batch request encoding")
}

/// Read all `docs` rows.
fn read_all_request(id: u64, scope: &RepoScope) -> BatchRequest {
    let mut b = Batch::new();
    b.id(id);
    b.scopes([scope.scope.clone()]);
    b.query("all", Query::from("docs").unwrap_build());
    b.try_build().expect("batch request encoding")
}

/// Read the single stored `docs` row back and compute its canonical content
/// hash — exactly the value a writer must present as `_prev_hash` next.
///
/// Numeric read rows are `QueryRecord::Full` (id-keyed `DVal::Map`, tag 22);
/// `as_value()` is `Null` for that shape, so the named map the validator
/// hashes is rebuilt here through the fixture dictionary (id → name, the
/// local adapter boundary). `canonical_hash` excludes the top-level
/// `_prev_hash` string key, matching the validator's own computation.
async fn current_hash(db: &ShamirDb, scope: &RepoScope) -> String {
    let resp = db
        .execute("testdb", &read_all_request(1, scope))
        .await
        .unwrap();
    let records = &resp.results[&OpSlot(0)].records;
    assert_eq!(records.len(), 1, "expected exactly one stored row");
    let named = row_named_value(&records[0], scope);
    canonical_hash(&named).expect("canonical hash serialization")
}

/// Rebuild the named `QueryValue::Map` of one numeric `Full` row through the
/// fixture dictionary. `docs` rows hold string fields only — anything else
/// panics so a codec regression surfaces instead of hashing the wrong bytes.
fn row_named_value(rec: &shamir_query_types::read::QueryRecord, scope: &RepoScope) -> QueryValue {
    let map = numeric_row_map(rec);
    let mut named = shamir_types::types::common::new_map();
    for name in ["key", "body", "_prev_hash"] {
        let id = scope
            .resolver
            .field(name)
            .expect("fixture dictionary knows docs fields");
        // Absent field (e.g. `_prev_hash` on v1) is skipped — the map must
        // match exactly what the validator's `old.to_query_value()` sees.
        match map.get(&id) {
            Some(shamir_query_types::write::DVal::String(s)) => {
                named.insert(name.to_owned(), QueryValue::Str(s.clone()));
            }
            Some(other) => panic!("docs field {name}: expected a string, got {other:?}"),
            None => {}
        }
    }
    QueryValue::Map(named)
}

/// Borrow the id-keyed `DVal::Map` of a numeric `Full` read row. Panics on
/// any other row shape so a producer regression surfaces instead of
/// silently reading nothing.
fn numeric_row_map(
    rec: &shamir_query_types::read::QueryRecord,
) -> &shamir_types::types::common::TMap<
    shamir_query_types::read::FieldId,
    shamir_query_types::write::DVal,
> {
    match rec {
        shamir_query_types::read::QueryRecord::Full(shamir_query_types::write::DVal::Map(m), _) => {
            m
        }
        other => panic!("expected a numeric Full row, got: {other:?}"),
    }
}

/// Read one string field out of a numeric `Full` row by dictionary name.
fn row_str(rec: &shamir_query_types::read::QueryRecord, scope: &RepoScope, name: &str) -> String {
    let map = numeric_row_map(rec);
    let id = scope
        .resolver
        .field(name)
        .expect("fixture dictionary knows docs fields");
    match map.get(&id) {
        Some(shamir_query_types::write::DVal::String(s)) => s.clone(),
        other => panic!("field {name}: expected a string, got {other:?}"),
    }
}

/// The exact numeric rejection surface a stale write must produce:
/// `Validator rejected: 0/[<_prev_hash id>]: 6` (FK1: field faults carry the
/// repo slot, the `IdPath` and the numeric `WireFaultCode`).
fn assert_stale_fault(msg: &str, scope: &RepoScope) {
    let prev_id = scope
        .resolver
        .field(PREV_HASH_FIELD)
        .expect("fixture dictionary knows _prev_hash");
    let expected = format!("Validator rejected: 0/[{}]: 6", prev_id.get());
    assert!(
        msg.contains(&expected),
        "rejection must be the numeric Validation fault on _prev_hash ({expected}), got: {msg}"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 1: the headline CAS sequence — accept, then stale-reject the replay
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cas_accepts_fresh_then_rejects_stale_replay() {
    let db = setup_db().await;
    let scope = docs_scope(&db).await;
    bind_cas_validator(&db, &scope).await;

    // v1: insert (no prior version, no _prev_hash). Insert is not bound, so
    // it is accepted unconditionally.
    db.execute(
        "testdb",
        &insert_request(1, mpack!({ "key": "doc1", "body": "v1" }), &scope),
    )
    .await
    .expect("v1 insert must succeed");

    let hash_v1 = current_hash(&db, &scope).await;

    // v2: update with _prev_hash = hash(v1) → ACCEPTED.
    let upd_v2 = update_request(
        2,
        "doc1",
        mpack!({ "body": "v2", "_prev_hash": @(QueryValue::Str(hash_v1.clone())) }),
        &scope,
    );
    db.execute("testdb", &upd_v2)
        .await
        .expect("v2 update with correct prev_hash must be accepted");

    // The row is now v2 (numeric Full row; read `body` through the dictionary).
    let resp = db
        .execute("testdb", &read_all_request(2, &scope))
        .await
        .unwrap();
    assert_eq!(
        row_str(&resp.results[&OpSlot(0)].records[0], &scope, "body"),
        "v2"
    );

    // Stale replay: another writer still holds hash(v1) and tries to update
    // AFTER the row already advanced to v2 → REJECTED with the numeric
    // Validation fault on `_prev_hash` (§15 — no guest/code strings).
    let stale = update_request(
        3,
        "doc1",
        mpack!({ "body": "v2_conflict", "_prev_hash": @(QueryValue::Str(hash_v1.clone())) }),
        &scope,
    );
    let err = db
        .execute("testdb", &stale)
        .await
        .expect_err("stale replay must be rejected");
    let msg = err.to_string();
    assert_stale_fault(&msg, &scope);

    // The conflicting write must NOT have landed — body is still v2.
    let resp = db
        .execute("testdb", &read_all_request(3, &scope))
        .await
        .unwrap();
    assert_eq!(
        row_str(&resp.results[&OpSlot(0)].records[0], &scope, "body"),
        "v2",
        "the stale write must not have overwritten v2"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 2: the correct chain v1 → v2 → v3 with fresh prev_hash each step
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cas_correct_chain_passes_each_step() {
    let db = setup_db().await;
    let scope = docs_scope(&db).await;
    bind_cas_validator(&db, &scope).await;

    db.execute(
        "testdb",
        &insert_request(1, mpack!({ "key": "chain", "body": "v1" }), &scope),
    )
    .await
    .expect("v1 insert must succeed");

    let hash_v1 = current_hash(&db, &scope).await;
    db.execute(
        "testdb",
        &update_request(
            2,
            "chain",
            mpack!({ "body": "v2", "_prev_hash": @(QueryValue::Str(hash_v1.clone())) }),
            &scope,
        ),
    )
    .await
    .expect("v2 with prev=hash(v1) must pass");

    let hash_v2 = current_hash(&db, &scope).await;
    assert_ne!(hash_v1, hash_v2, "content changed, hash must advance");

    db.execute(
        "testdb",
        &update_request(
            3,
            "chain",
            mpack!({ "body": "v3", "_prev_hash": @(QueryValue::Str(hash_v2.clone())) }),
            &scope,
        ),
    )
    .await
    .expect("v3 with prev=hash(v2) must pass");

    let resp = db
        .execute("testdb", &read_all_request(2, &scope))
        .await
        .unwrap();
    assert_eq!(
        row_str(&resp.results[&OpSlot(0)].records[0], &scope, "body"),
        "v3",
        "the chain v1→v2→v3 must have advanced the row to v3"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 3: a blind update (no _prev_hash) on an existing row is rejected
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cas_rejects_blind_update_without_prev_hash() {
    let db = setup_db().await;
    let scope = docs_scope(&db).await;
    bind_cas_validator(&db, &scope).await;

    db.execute(
        "testdb",
        &insert_request(1, mpack!({ "key": "blind", "body": "v1" }), &scope),
    )
    .await
    .expect("v1 insert must succeed");

    // Update with NO _prev_hash on an existing row → rejected as stale.
    let err = db
        .execute(
            "testdb",
            &update_request(2, "blind", mpack!({ "body": "v2" }), &scope),
        )
        .await
        .expect_err("an update without _prev_hash on an existing row must be rejected");
    assert_stale_fault(&err.to_string(), &scope);
}

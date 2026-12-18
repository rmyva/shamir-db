//! #2196 C3 — counted-closure attempt-count proofs that call the ACTUAL
//! production classifier. Unlike the pure decision-table tests in
//! `synthetic_decision_tests` (which attach hand-picked
//! `UniqueRetryCause` values), the attempt closures here classify EVERY
//! failing attempt through the real production pieces —
//! `set_target_index_ids` (the pre-error target-index-id derivation over a
//! REAL repo's registered unique definitions + interner) and
//! `commit_unique_retry_cause` (the real parser + target-index-id predicate
//! over the commit-time `UniqueViolation` key bytes) — AND, for the STAGE-time
//! path, `stage_unique_retry_cause` (the real `DbError::DuplicateKey` detail
//! parser + target-index-id predicate) over the EXACT validator detail string
//! the unique-index validators emit — and feed the
//! classified cause straight into `retry_on_unique_violation`.
//!
//! SCOPE HONESTY: these are classifier-level proofs, NOT end-to-end ones —
//! the attempt closure is synthetic (there is no attempt-count hook in the
//! production commit path), so a violation on a FOREIGN index (its parsed
//! id is not one of the op's target index ids) must yield EXACTLY ONE
//! attempt, while a violation on the op's OWN target index (different key
//! value — the id-match cause deliberately carries no same-key/value proof)
//! is retried and exhausts the budget at exactly THREE attempts, the
//! original `unique_violation` error surfacing unchanged. The REAL
//! end-to-end foreign-index and target-value regressions remain in
//! `foreign_index_tests`; nothing here claims to replace them.

use std::cell::Cell;
use std::rc::Rc;

use bytes::Bytes;
use shamir_index::model::identity::markers::UNIQUE_V2;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::batch::BatchError;
use shamir_query_types::write::SetOp;
use shamir_types::core::interner::Interner;
use shamir_types::types::record_id::RecordId;

use crate::query::batch::runner::query_runner::{
    commit_unique_retry_cause, retry_on_unique_violation, set_target_index_ids,
    stage_unique_retry_cause,
};

use super::fixtures::{make_repo, synth_query_err, table_scope};

/// Build a minimal `SetOp` whose SET key document carries EXACTLY the single
/// top-level field `field` — the exact key shape `set_target_index_ids`
/// classifies. The key/value docs lower through the REAL interner-backed
/// `scope` (the default empty scope would refuse every textual field at
/// `build` time); each caller creates it from the fixture repo before use.
fn keyed_set_op(table: &str, field: &str, scope: &Rc<dyn FieldResolver>) -> SetOp {
    write::upsert(table)
        .scoped(Rc::clone(scope))
        .key(doc().set(field, "k").unwrap())
        .value(doc().set(field, "k").unwrap().set("score", 0).unwrap())
        .build()
        .unwrap()
}

/// The COMMIT-time `CommitError::UniqueViolation { key }` wire layout
/// (`IndexRecordKey::to_bytes`, pinned by `unique_violation_key_index_id`):
/// `[namespace byte UNIQUE_V2][u64 LE name_interned][identity]`. The
/// `identity` bytes stand in for the violating record's key VALUE —
/// deliberately different per call so a "same index, different key value"
/// collision is representable; the classifier never inspects them.
fn commit_violation_key(index_id: u64, identity_seed: u8) -> Bytes {
    let mut key = Vec::with_capacity(9 + 8);
    key.push(UNIQUE_V2);
    key.extend_from_slice(&index_id.to_le_bytes());
    key.extend_from_slice(&[identity_seed; 8]);
    Bytes::from(key)
}

/// Build the EXACT stage-time `DbError::DuplicateKey` detail string the
/// unique-index validators in
/// `crates/index/shamir-index/src/base_index/index_manager_unique/validate.rs`
/// emit (`format!("Unique index '{}' violated: value already exists for
/// record {:?}", existing_id)`): the interned id in decimal
/// form between the strict prefix and middle separators, followed by the
/// committing owner's record id in `RecordId`'s Debug form (`RecordId(<base58>)`).
/// `stage_unique_retry_cause`'s strict parse is total over exactly this shape.
fn stage_duplicate_key_detail(index_id: u64, owner_id: RecordId) -> String {
    format!("Unique index '{index_id}' violated: value already exists for record {owner_id:?}")
}

/// Classified-cause attempt factory: every invocation is counted and fails
/// with `(error, cause)` where `cause` is computed by the PRODUCTION
/// classifier from the supplied commit-time violation key — exactly the
/// `Err((e, commit_unique_retry_cause(...)))` shape the implicit SET arm
/// produces.
fn classifier_failing_closure(
    counter: Rc<Cell<usize>>,
    error: BatchError,
    violation_key: Bytes,
    target_index_ids: Vec<u64>,
) -> impl FnMut() -> super::fixtures::SynthAttempt {
    move || {
        let n = counter.get();
        counter.set(n + 1);
        let (error, violation_key) = (error.clone(), violation_key.clone());
        let target_index_ids = target_index_ids.clone();
        Box::pin(async move {
            let cause = commit_unique_retry_cause(Some(&violation_key), &target_index_ids);
            Err((error, cause))
        })
    }
}

/// Classified-cause attempt factory for the STAGE-time path: every
/// invocation is counted and fails with `(error, cause)` where `cause` is
/// computed by the PRODUCTION `stage_unique_retry_cause` from the supplied
/// `DbError::DuplicateKey` validator detail — exactly the classification the
/// implicit SET arm's `DuplicateKey` branch performs.
fn stage_classifier_failing_closure(
    counter: Rc<Cell<usize>>,
    error: BatchError,
    detail: String,
    target_index_ids: Vec<u64>,
) -> impl FnMut() -> super::fixtures::SynthAttempt {
    move || {
        let n = counter.get();
        counter.set(n + 1);
        let (error, detail) = (error.clone(), detail.clone());
        let target_index_ids = target_index_ids.clone();
        Box::pin(async move {
            let cause = stage_unique_retry_cause(&detail, &target_index_ids);
            Err((error, cause))
        })
    }
}

/// A STAGE-time `DbError::DuplicateKey` whose violated index id belongs to a
/// FOREIGN unique index (the `email`-covered `by_email` index, resolved by
/// the production `set_target_index_ids` against the real registered
/// definitions), reported with the EXACT validator detail string, classifies
/// to NO retry cause via the production `stage_unique_retry_cause`: the
/// counted closure runs EXACTLY ONE attempt and the original
/// `unique_violation` error surfaces unchanged.
#[tokio::test]
async fn stage_classifier_foreign_index_duplicate_attempts_exactly_once() {
    let counter = Rc::new(Cell::new(0));
    let repo = make_repo("users", &["name"]).await;
    repo.get_table("users")
        .await
        .unwrap()
        .create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    let table = repo.get_table("users").await.unwrap();
    let interner: &Interner = table.interner().get().await.unwrap();

    // The op's own target index id, derived by the PRODUCTION classifier
    // from the real `by_key` definition (key doc = exactly ["name"]).
    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    let target_index_ids =
        set_target_index_ids(&table, interner, &keyed_set_op("users", "name", &scope));
    assert!(
        !target_index_ids.is_empty(),
        "the by_key unique index must resolve as the op's target index id"
    );
    // The FOREIGN index's id, derived the same production way (key doc =
    // exactly ["email"] → by_email only).
    let foreign_scope = table_scope(&repo, "users", &["email", "score"]).await;
    let foreign_index_ids = set_target_index_ids(
        &table,
        interner,
        &keyed_set_op("users", "email", &foreign_scope),
    );
    assert!(
        !foreign_index_ids.is_empty(),
        "the by_email unique index must resolve as the foreign index id"
    );
    assert_ne!(
        target_index_ids[0], foreign_index_ids[0],
        "distinct unique indexes must carry distinct interned ids"
    );
    // Sanity: the production stage classifier itself maps the foreign-index
    // validator detail to NO cause (parse succeeds, id does not match).
    let foreign_detail = stage_duplicate_key_detail(foreign_index_ids[0], RecordId([0xA1; 16]));
    assert!(
        stage_unique_retry_cause(&foreign_detail, &target_index_ids).is_none(),
        "a foreign-index DuplicateKey detail must classify to no retry cause"
    );

    let result = retry_on_unique_violation(stage_classifier_failing_closure(
        counter.clone(),
        synth_query_err("stage-foreign-index"),
        foreign_detail,
        target_index_ids,
    ))
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("stage-foreign-index")),
        "the foreign-index stage duplicate must surface unchanged"
    );
    assert_eq!(
        counter.get(),
        1,
        "a foreign-index stage collision is attempted EXACTLY once"
    );
}

/// A STAGE-time `DbError::DuplicateKey` whose violated index id IS the op's
/// own target index id — the validator detail for the SAME `by_key` index
/// with a DIFFERENT key value/owner text — classifies via the production
/// `stage_unique_retry_cause` to `TargetIndexMatch`: the counted closure
/// runs EXACTLY THREE attempts (the bounded budget), then the ORIGINAL
/// `unique_violation` error surfaces unchanged.
#[tokio::test]
async fn stage_classifier_target_index_duplicate_with_different_value_retries_three_attempts() {
    let counter = Rc::new(Cell::new(0));
    let repo = make_repo("users", &["name"]).await;
    let table = repo.get_table("users").await.unwrap();
    let interner: &Interner = table.interner().get().await.unwrap();

    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    let target_index_ids =
        set_target_index_ids(&table, interner, &keyed_set_op("users", "name", &scope));
    assert!(
        !target_index_ids.is_empty(),
        "the by_key unique index must resolve as the op's target index id"
    );
    // Same target index, DIFFERENT key value/owner text: the detail's owner
    // record id differs from any owner this op could have written; the
    // classifier is value/owner-blind by design and maps this to
    // `TargetIndexMatch`.
    let own_index_detail = stage_duplicate_key_detail(target_index_ids[0], RecordId([0x0B; 16]));

    let result = retry_on_unique_violation(stage_classifier_failing_closure(
        counter.clone(),
        synth_query_err("stage-target-index-different-value"),
        own_index_detail,
        target_index_ids,
    ))
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("stage-target-index-different-value")),
        "exhaustion surfaces the ORIGINAL unique_violation error exactly"
    );
    assert_eq!(
        counter.get(),
        3,
        "a target-index stage collision is retried to EXACTLY three attempts"
    );
}

/// A commit-time `unique_violation` whose violated index id belongs to a
/// FOREIGN unique index (the `email`-covered `by_email` index, resolved by
/// the production `set_target_index_ids` against the real registered
/// definitions) classifies to NO retry cause: the counted closure runs
/// EXACTLY ONE attempt and the original `unique_violation` error surfaces
/// unchanged.
#[tokio::test]
async fn classifier_foreign_index_violation_attempts_exactly_once() {
    let counter = Rc::new(Cell::new(0));
    let repo = make_repo("users", &["name"]).await;
    repo.get_table("users")
        .await
        .unwrap()
        .create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    let table = repo.get_table("users").await.unwrap();
    let interner: &Interner = table.interner().get().await.unwrap();

    // The op's own target index id, derived by the PRODUCTION classifier
    // from the real `by_key` definition (key doc = exactly ["name"]).
    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    let target_index_ids =
        set_target_index_ids(&table, interner, &keyed_set_op("users", "name", &scope));
    assert!(
        !target_index_ids.is_empty(),
        "the by_key unique index must resolve as the op's target index id"
    );
    // The FOREIGN index's id, derived the same production way (key doc =
    // exactly ["email"] → by_email only).
    let foreign_scope = table_scope(&repo, "users", &["email", "score"]).await;
    let foreign_index_ids = set_target_index_ids(
        &table,
        interner,
        &keyed_set_op("users", "email", &foreign_scope),
    );
    assert!(
        !foreign_index_ids.is_empty(),
        "the by_email unique index must resolve as the foreign index id"
    );
    assert_ne!(
        target_index_ids[0], foreign_index_ids[0],
        "distinct unique indexes must carry distinct interned ids"
    );
    // Sanity: the production classifier itself maps the foreign-index
    // violation key to NO cause (parse succeeds, id does not match).
    let foreign_key = commit_violation_key(foreign_index_ids[0], 0xE1);
    assert!(
        commit_unique_retry_cause(Some(&foreign_key), &target_index_ids).is_none(),
        "a foreign-index violation key must classify to no retry cause"
    );

    let result = retry_on_unique_violation(classifier_failing_closure(
        counter.clone(),
        synth_query_err("foreign-index"),
        foreign_key,
        target_index_ids,
    ))
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("foreign-index")),
        "the foreign-index violation must surface unchanged"
    );
    assert_eq!(
        counter.get(),
        1,
        "a foreign-index collision is attempted EXACTLY once"
    );
}

/// A commit-time `unique_violation` whose violated index id IS the op's own
/// target index id (the collision is on the same `by_key` index with a
/// DIFFERENT key value — the production index-id cause deliberately carries
/// no same-key/value proof) classifies to `TargetIndexMatch`: the counted
/// closure runs EXACTLY THREE attempts (the bounded budget), then the
/// ORIGINAL `unique_violation` error surfaces unchanged.
#[tokio::test]
async fn classifier_target_index_collision_with_different_value_retries_three_attempts() {
    let counter = Rc::new(Cell::new(0));
    let repo = make_repo("users", &["name"]).await;
    let table = repo.get_table("users").await.unwrap();
    let interner: &Interner = table.interner().get().await.unwrap();

    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    let target_index_ids =
        set_target_index_ids(&table, interner, &keyed_set_op("users", "name", &scope));
    assert!(
        !target_index_ids.is_empty(),
        "the by_key unique index must resolve as the op's target index id"
    );
    // Same target index, DIFFERENT key value: the identity bytes differ from
    // any committed owner's value; the classifier is value-blind by design
    // and maps this to `TargetIndexMatch`.
    let own_index_key = commit_violation_key(target_index_ids[0], 0xD7);

    let result = retry_on_unique_violation(classifier_failing_closure(
        counter.clone(),
        synth_query_err("target-index-different-value"),
        own_index_key,
        target_index_ids,
    ))
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("target-index-different-value")),
        "exhaustion surfaces the ORIGINAL unique_violation error exactly"
    );
    assert_eq!(
        counter.get(),
        3,
        "a target-index collision is retried to EXACTLY three attempts"
    );
}

//! Tests for query reference dependencies between batch ops (numeric FK1
//! form: `QueryRef` carries an `OpSlot` plus typed `NavStep`s, never an
//! alias/path string).
//!
//! Field spellings are lowered through an interner-backed
//! `LocalFieldDictionary`: after seeding, the test reads the actual
//! `FieldId`s the engine's interner assigned to the record's fields, so the
//! dictionary is guaranteed to match the stored records (positive path).
//! A spelling that is never touched would be a typed refusal
//! (`DictError::UnknownField`) — the negative path builders take instead of
//! guessing an ID.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::val::{qref, NavStepInput};
use shamir_query_builder::write::{self, doc, FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;

use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::read::QueryRecord;

use super::super::common::setup_resolver;

/// Interner-backed dictionary for the `users` table: every spelling is
/// interned via `touch_ind` in the REAL table interner (persisted), so the
/// scoped builder lowers to exactly the `FieldId`s the stored rows carry and
/// the interner is guaranteed to match the seeded records (positive path).
async fn users_scope(resolver: &super::super::common::TestResolver) -> Rc<dyn FieldResolver> {
    let repo = resolver.db.get_repo(&resolver.repo).unwrap();
    let table = repo.get_table("users").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in ["name", "status"] {
        let id = match interner.touch_ind(name).expect("interner touch succeeds") {
            TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
        };
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    table.interner().persist().await.unwrap();
    Rc::new(dict)
}

/// `QueryRef` to op `slot`, first record, field `field` — the numeric
/// equivalent of the legacy `handle.first().field("name")` alias/path form.
fn first_row_field(
    op: u64,
    scope: &dyn FieldResolver,
    field: &str,
) -> shamir_query_types::filter::FilterValue {
    qref(
        op,
        scope,
        [NavStepInput::Index(0), NavStepInput::Key(field.to_string())],
    )
    .expect("reference resolves in interner-backed test scope")
}

/// Return the `name` value of an in-process ID-keyed [`QueryRecord::Full`]
/// row (design §C: rows stay ID-native in-process; the row BIN/typed shape
/// is only chosen at the final wire projection). `scope` resolves the
/// published [`FieldId`] for the `name` spelling.
fn direct_row_name(record: &QueryRecord, scope: &dyn FieldResolver) -> Option<String> {
    let id = scope
        .field("name")
        .expect("name must resolve in the test scope");
    match record {
        QueryRecord::Full(shamir_query_types::write::DVal::Map(map), _) => match map.get(&id) {
            Some(shamir_query_types::write::DVal::String(s)) => Some(s.clone()),
            Some(other) => panic!("field 'name' is not a string, got {other:?}"),
            None => None,
        },
        other => panic!("in-process results must be ID-keyed Full rows (design §C), got {other:?}"),
    }
}

// ============================================================================
// Positive oracle: dependent $query ref under the negotiated encoding
// ============================================================================
//
// Design contract (`docs/dev-artifacts/design/field-id-wire.md:128` / §C):
// the engine retains navigable ID-native rows until all references are
// evaluated and only chooses the row BIN at the final wire projection, so
// in-process slot results are the engine's local `QueryRecord::Direct` rows.
//
// There is deliberately NO second, Name-encoding twin of this oracle:
// `result_encoding` is a retired tombstone on the wire `BatchRequest`
// (ops/batch/req/batch_request.rs §14, member 12 refused), so no public
// Name-vs-ID selector exists to parameterize the oracle against — a second
// copy would only duplicate this builder path byte-for-byte. This single
// test IS the Id-encoded path; it asserts the actual referenced row value,
// not just a row count.
/// Positive oracle for numeric `$query` refs: op slot 1 filters
/// `name == op-slot-0's first row's name` via a typed `QueryRef`, and must
/// return exactly Alice's row. This exercises the field-id-wire.md:128/§C
/// contract directly: the engine retains navigable ID-native rows for
/// dependency evaluation, while the in-process slot results stay local
/// `QueryRecord::Direct` rows (the row BIN is chosen only at final wire
/// projection).
#[tokio::test]
async fn test_dependent_query_ref() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;

    // Seed users (lowered through the interner-backed scope).
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Carol")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            ),
        scope.as_ref(),
    )
    .expect("seed insert lowers in test scope");
    let seed_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Query 1 (slot 0): get active users.
    // Query 2 (slot 1): get users where name == op-slot-0's first row's
    // `name` (numeric QueryRef: Index(0) → Key(id(name))).
    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "active",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("status", "active"),
    )
    .expect("active query lowers in test scope");
    b.try_query(
        "first_active",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("name", first_row_field(0, &*scope, "name")),
    )
    .expect("first_active query lowers in test scope");
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Two stages: [slot 0], [slot 1]
    assert_eq!(resp.execution_plan.len(), 2);
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 2); // Alice + Carol
    assert_eq!(resp.results[&OpSlot(1)].records.len(), 1); // Alice
                                                           // Assert the ACTUAL referenced row value: slot 1's in-process row is a
                                                           // local Direct row (design §C); check it is Alice's record — proving the
                                                           // numeric $query ref resolved slot 0's first active row, not just any row.
    assert_eq!(
        direct_row_name(&resp.results[&OpSlot(1)].records[0], &*scope).as_deref(),
        Some("Alice"),
        "dependent query must return the row its numeric $query ref resolved \
         to (field-id-wire.md:128 navigable ID-native dependency evaluation)"
    );
}

// ============================================================================
// Edge provenance (task #628 — Epic01/A): `after`-only deps must NOT leak
// resolved_refs into the dependent op's FilterContext.
// ============================================================================

/// Integration-level sanity check for edge provenance end-to-end through
/// `execute_batch`: `marker` has `after: [slot 0]` only (Explicit edge, no
/// `$query` anywhere in `marker`'s own op) and must still be ordered after
/// slot 0; `leak_probe` separately references slot 0 via a real numeric
/// `QueryRef` (DataFlow edge) and must resolve correctly. This proves
/// Explicit ordering and DataFlow resolution both work through the full
/// planner+executor pipeline post-#628.
///
/// The precise, regression-proof unit coverage for "an Explicit-only edge
/// must not leak resolved_refs" lives at `build_resolved_refs` level in
/// `query_runner_tests.rs` (`build_resolved_refs_excludes_explicit_only_edge`)
/// — a black-box test cannot isolate that case because the planner always
/// promotes any real `QueryRef` (which names an `OpSlot`) to at least
/// `DataFlow` provenance, so a slot that is *only* ever named via `after`
/// has, by construction, nothing in the op tree that would observably
/// "leak" if resolved_refs were wrong.
#[tokio::test]
async fn after_only_dep_does_not_resolve_query_ref() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;

    // Seed users (lowered through the interner-backed scope).
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            ),
        scope.as_ref(),
    )
    .expect("seed insert lowers in test scope");
    let seed_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Slot 0: `active` read.
    // Slot 1: `marker` — a plain Insert with `after: [slot 0]` only (no
    //   `$query` ref anywhere in its own op tree, so its only dependency edge
    //   on slot 0 is Explicit).
    // Slot 2: `leak_probe` — a Read whose WHERE clause resolves a numeric
    //   QueryRef to op slot 0, first row, `name` DIRECTLY (its own real
    //   `$query` ref, which makes `leak_probe` depend on slot 0 via DataFlow —
    //   this is the control to prove refs CAN resolve when the edge is
    //   DataFlow).
    let mut b = Batch::new();
    b.id(2);
    let active = b
        .try_query(
            "active",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("status", "active"),
        )
        .expect("active query lowers in test scope");
    let marker = b
        .try_insert(
            "marker",
            write::insert("users").row(
                doc()
                    .set("name", "Marker")
                    .unwrap()
                    .set("status", "marker")
                    .unwrap(),
            ),
            scope.as_ref(),
        )
        .expect("marker insert lowers in test scope");
    b.after(&marker, &active);

    // Control: leak_probe legitimately references op slot 0 via QueryRef —
    // this MUST resolve (proves DataFlow edges still work after the change).
    b.try_query(
        "leak_probe",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("name", first_row_field(0, &*scope, "name")),
    )
    .expect("leak_probe query lowers in test scope");

    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Sanity: slot 0 really is ordered before slot 1 (Explicit edge).
    let active_stage = resp
        .execution_plan
        .iter()
        .position(|s| s.contains(&OpSlot(0)))
        .unwrap();
    let marker_stage = resp
        .execution_plan
        .iter()
        .position(|s| s.contains(&OpSlot(1)))
        .unwrap();
    assert!(
        active_stage < marker_stage,
        "marker (slot 1) must run after active (slot 0) (Explicit ordering)"
    );

    // The DataFlow control resolves correctly (proves $query refs still
    // work) AND to the right value: slot 0's first active row is Alice.
    assert_eq!(
        resp.results[&OpSlot(2)].records.len(),
        1,
        "leak_probe's own $query ref to op slot 0 must resolve (DataFlow edge)"
    );
    assert_eq!(
        direct_row_name(&resp.results[&OpSlot(2)].records[0], &*scope).as_deref(),
        Some("Alice"),
        "leak_probe must resolve slot 0's first row's name (positive DataFlow oracle)"
    );
}

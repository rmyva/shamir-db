//! Explicit `after` ordering, edge provenance, retired-grammar decode
//! rejections and multi-hop mixed chains.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::doc;
use shamir_query_builder::{ddl, write};

use super::scope;
use crate::query::batch::{BatchError, BatchLimits, BatchPlanner, BatchRequest};
use shamir_query_types::batch::{BatchOp, EdgeKind, QueryEntry};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_types::types::common::new_map;

// ============================================================================
// EXPLICIT `after` ORDERING TESTS
// ============================================================================

#[test]
fn test_after_orders_into_later_stage() {
    // B has `after: ["a"]` with no $query refs — should land in a later stage.
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Alice").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_after_unknown_alias_error() {
    // Planner-validation test: the builder's `after()` takes a Handle, so it
    // cannot construct an `after` naming a slot that isn't registered — which
    // is exactly the invalid input this test must feed the planner.
    // FK1 row 7: `after` entries are numeric op slots; the retired text-slot
    // form is refused at decode, so the invalid input is a numeric slot that
    // no declared op occupies.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "a",
        write::insert("users").row(doc().set("name", "Alice").unwrap()),
        &*scope(),
    )
    .unwrap();
    let mut request = b.build();
    request
        .queries
        .get_mut(&OpSlot(0))
        .expect("op slot 0 declared")
        .after
        .push(OpSlot(99));
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(
        matches!(
            &err,
            BatchError::UnknownAlias { alias, .. }
            if *alias == OpSlot(99)
        ),
        "expected UnknownAlias for slot 99, got: {:?}",
        err
    );
}

#[test]
fn test_after_circular_dependency() {
    // A mutual `after` (circular) needs forward slot references the
    // Handle-based `after()` cannot express — and that impossibility is the
    // point. This validation test mutates the request entries directly.
    let mut b = Batch::new();
    b.id(1);
    b.create_table("a", ddl::create_table("t1").repo("main"));
    b.create_table("b", ddl::create_table("t2").repo("main"));
    let mut request = b.build();
    request
        .queries
        .get_mut(&OpSlot(0))
        .expect("op slot 0 declared")
        .after
        .push(OpSlot(1));
    request
        .queries
        .get_mut(&OpSlot(1))
        .expect("op slot 1 declared")
        .after
        .push(OpSlot(0));
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(
        matches!(err, BatchError::CircularDependency { .. }),
        "expected CircularDependency, got: {:?}",
        err
    );
}

#[test]
fn test_after_with_at_prefix_normalizes() {
    // RETIRED with the text grammar: `after: ["@a"]` normalization no longer
    // exists — FK1 row 7 `after` entries are numeric op slots, and the mpack!
    // helper can only emit string-keyed maps, so this positive case now goes
    // through the builder's numeric `after` (slot 0 <- slot 1).
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Bob").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

// ============================================================================
// EDGE PROVENANCE TESTS (task #628 — Epic01/A)
// ============================================================================

#[test]
fn edge_provenance_pure_after_is_explicit() {
    // b `after` a, with no `$query` ref between them → Explicit only.
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Alice").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("b must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::Explicit));
}

#[test]
fn edge_provenance_pure_query_ref_is_dataflow() {
    // orders depends on users purely via $query (where_eq) — no `after`.
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_eq("user_id", users.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("orders must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::DataFlow));
}

#[test]
fn edge_provenance_after_and_query_ref_on_same_alias_is_both() {
    // orders both `after`s users AND references it via $query — dedup with
    // both flags preserved (EdgeKind::Both), not an error.
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let orders = b
        .try_query(
            "orders",
            Query::from("orders")
                .with_scope(scope())
                .where_eq("user_id", users.all()),
        )
        .unwrap();
    b.after(&orders, &users);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("orders must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::Both));
}

/// A wire-mode-oracle fixture: a valid numeric `BatchRequest` whose slot-1
/// entry declares `after: [0]`, encoded through the real numeric codec.
///
/// The retired-text refusal tests start from this control and mutate ONLY the
/// `after` item, so a decode failure is specifically attributable to the
/// malformed after slot rather than to some other non-wire fixture defect.
/// (`rmp_serde::from_slice` outside wire mode refuses every `BatchRequest` —
/// the request DTO is wire-only — so it can never be the decode oracle here.)
fn numeric_after_control() -> BatchRequest {
    let mut queries = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::CancelTx(7),
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: None,
        },
    );
    queries.insert(
        OpSlot(1),
        QueryEntry {
            op: BatchOp::CancelTx(9),
            return_result: true,
            abort_on_skip: false,
            after: vec![OpSlot(0)],
            when: None,
        },
    );
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(Vec::new())
}

/// Decode wire bytes into a raw rmpv tree, replace slot 1's `after` payload
/// (wire field id 2) with a single text element, and re-encode numerically.
fn with_text_after_slot(bytes: &[u8], text: &str) -> Vec<u8> {
    let mut tree = rmpv::decode::read_value(&mut std::io::Cursor::new(bytes))
        .expect("control encodes to a valid msgpack tree");
    let rmpv::Value::Map(header) = &mut tree else {
        panic!("request wire form is not a map");
    };
    let queries = header
        .iter_mut()
        .find_map(|(key, value)| match key {
            rmpv::Value::Integer(index) if index.as_u64() == Some(7) => Some(value),
            _ => None,
        })
        .expect("request wire form carries queries (field 7)");
    let rmpv::Value::Map(entries) = queries else {
        panic!("queries is not a map");
    };
    let slot1 = entries
        .iter_mut()
        .find_map(|(key, value)| match key {
            rmpv::Value::Integer(slot) if slot.as_u64() == Some(1) => Some(value),
            _ => None,
        })
        .expect("queries carries slot 1");
    let rmpv::Value::Map(entry) = slot1 else {
        panic!("slot 1 is not a map");
    };
    let after = entry
        .iter_mut()
        .find_map(|(key, value)| match key {
            rmpv::Value::Integer(field) if field.as_u64() == Some(2) => Some(value),
            _ => None,
        })
        .expect("entry carries after (field 2)");
    *after = rmpv::Value::Array(vec![rmpv::Value::String(text.into())]);
    let mut out = Vec::new();
    rmpv::encode::write_value(&mut out, &tree).unwrap();
    out
}

fn assert_text_after_slot_is_refused(text: &str) {
    let control = numeric_after_control();
    let bytes = wire_encode(&control).expect("numeric control encodes");
    assert!(
        wire_decode::<BatchRequest>(&bytes).is_ok(),
        "numeric `after` control must decode in wire mode"
    );
    let mutated = with_text_after_slot(&bytes, text);
    assert!(
        wire_decode::<BatchRequest>(&mutated).is_err(),
        "retired text `after` slot {text:?} must be refused at decode"
    );
}

#[test]
fn after_with_bracket_path_tail_is_rejected() {
    // FK1 row 7: `after` entries are numeric op slots; the retired text form
    // (including a value-path tail like "users[0].id") is refused at decode,
    // not at planning. The numeric control decodes; only the mutated text
    // after slot is refused.
    assert_text_after_slot_is_refused("users[0].id");
}

#[test]
fn after_with_dot_path_tail_is_rejected() {
    // Same refusal for a dotted path tail: `after` is slot-only ordering.
    assert_text_after_slot_is_refused("users.id");
}

// ============================================================================
// Multi-hop mixed chain (task #630 — Epic01/C gap #1)
// ============================================================================
//
// A -> B by pure `$query` (DataFlow), B -> C by pure `after` (Explicit),
// C -> D by BOTH `after` and `$query` on the same alias (Both). Existing
// coverage (edge_provenance_* tests above) only exercises each edge kind in
// isolation between a single pair of aliases; this test walks a >=3-hop
// chain mixing all three kinds end to end, and asserts both the stage
// ordering and the provenance recorded at each hop.

#[test]
fn multi_hop_chain_mixes_dataflow_explicit_and_both_edges() {
    let mut b = Batch::new();
    b.id(1);

    // A -> B: pure $query (DataFlow).
    let a = b
        .try_query("a", Query::from("t").with_scope(scope()))
        .unwrap();
    let b_h = b
        .try_query(
            "b",
            Query::from("t").with_scope(scope()).where_eq("x", a.all()),
        )
        .unwrap();

    // B -> C: pure `after` (Explicit) — C has no $query ref to b at all.
    let c = b
        .try_query("c", Query::from("t").with_scope(scope()))
        .unwrap();
    b.after(&c, &b_h);

    // C -> D: BOTH `after` AND `$query` on the same alias (Both).
    let d = b
        .try_query(
            "d",
            Query::from("t").with_scope(scope()).where_eq("y", c.all()),
        )
        .unwrap();
    b.after(&d, &c);

    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    // Strict 4-stage chain: a < b < c < d.
    assert_eq!(
        plan.stages.len(),
        4,
        "expected 4 sequential stages: {plan:?}"
    );
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert_eq!(plan.stages[2], vec![OpSlot(2)]);
    assert_eq!(plan.stages[3], vec![OpSlot(3)]);

    // Provenance per hop.
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(1))
            .and_then(|p| p.get(&OpSlot(0))),
        Some(&EdgeKind::DataFlow),
        "a->b must be DataFlow-only"
    );
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(2))
            .and_then(|p| p.get(&OpSlot(1))),
        Some(&EdgeKind::Explicit),
        "b->c must be Explicit-only"
    );
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(3))
            .and_then(|p| p.get(&OpSlot(2))),
        Some(&EdgeKind::Both),
        "c->d must be Both"
    );
}

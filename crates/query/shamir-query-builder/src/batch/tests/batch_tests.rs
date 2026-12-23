//! Unit tests for the fluent `Batch` assembler, migrated to the FK1 numeric
//! grammar: explicit test dictionary scopes, numeric op slots (`OpSlot`),
//! id-keyed storage rows (`DVal` maps keyed by `FieldId`), and the fallible
//! write-op build APIs.

use std::rc::Rc;

use shamir_query_types::batch::{BatchLimits, BatchOp};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot, ScopeTable};
use shamir_query_types::write::DVal;

use crate::batch::{Batch, BuildError, Durability, Handle, Isolation};
use crate::dict::{DictError, FieldResolver};
use crate::filter;
use crate::query::Query;
use crate::val::{qref_all, NavStepInput};
use crate::write::{self, doc};

// ── dictionary scope ────────────────────────────────────────────────

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

fn path(segments: &[&str]) -> IdPath {
    IdPath::new(segments.iter().map(|s| fid(s)).collect()).expect("nonempty path")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// Encode through the canonical numeric wire codec (named msgpack refuses
/// `FieldId`).
fn wire_bytes<T: serde::Serialize>(value: &T) -> Vec<u8> {
    shamir_query_types::wire::codec::wire_encode(value).expect("wire encode")
}

fn key(name: &str) -> NavStepInput {
    NavStepInput::Key(name.to_string())
}

/// A fresh query bound to the test dictionary scope.
fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

// ============================================================================
// owned vs borrowed request encoding; insert payload handling
// ============================================================================

#[test]
fn owned_request_matches_reusable_borrowed_request_and_moves_insert_payload() {
    let mut batch = Batch::named("owned");
    let payload = String::from("allocation-identity");
    batch
        .try_insert(
            "items",
            write::insert("items").row(doc().set("body", payload).unwrap()),
            scope().as_ref(),
        )
        .unwrap();
    let first = wire_bytes(&batch.try_build().unwrap());
    let second = wire_bytes(&batch.try_build().unwrap());
    let owned = batch.try_into_request().unwrap();
    assert_eq!(first, second);
    assert_eq!(first, wire_bytes(&owned));
    // The row must land as one id-keyed storage record carrying the payload.
    match &owned.queries[&OpSlot(0)].op {
        BatchOp::Insert(insert) => {
            assert_eq!(insert.records_idmsgpack.len(), 1);
            let row: DVal =
                shamir_query_types::wire::codec::wire_decode(insert.records_idmsgpack[0].as_ref())
                    .unwrap();
            match &row {
                DVal::Map(fields) => {
                    assert_eq!(
                        fields.get(&fid("body")),
                        Some(&DVal::String("allocation-identity".into()))
                    );
                }
                other => panic!("expected id-keyed record map, got {other:?}"),
            }
        }
        other => panic!("expected insert, got {other:?}"),
    }
}

#[test]
fn return_flagged_sets_return_all_false_and_no_return_only() {
    let mut b = Batch::new();
    b.try_query("visible", q("users")).unwrap();
    b.try_query_silent("hidden", q("temp")).unwrap();
    b.return_flagged();
    let req = b.build();
    assert!(!req.return_all);
    assert!(req.return_only.is_none());
}

#[test]
fn return_flagged_then_return_all_restores_default() {
    let mut b = Batch::new();
    b.return_flagged();
    assert!(!b.build().return_all);
    b.return_all();
    let req = b.build();
    assert!(req.return_all);
    assert!(req.return_only.is_none());
}

// ============================================================================
// Handle / RowRef path construction
// ============================================================================

#[test]
fn handle_column_single_field() {
    let h = Handle {
        alias: "users".into(),
        slot: 0,
    };
    let fv = h
        .column(scope().as_ref(), [key("id")])
        .expect("field resolved");
    match fv {
        shamir_query_types::filter::FilterValue::QueryRef { reference } => {
            assert_eq!(reference.op, OpSlot(0));
            assert_eq!(
                reference.steps,
                vec![
                    shamir_query_types::read::NavStep::All,
                    shamir_query_types::read::NavStep::Field(fid("id")),
                ],
            );
        }
        other => panic!("expected QueryRef, got {other:?}"),
    }
}

#[test]
fn handle_column_nested_field() {
    let h = Handle {
        alias: "users".into(),
        slot: 3,
    };
    let fv = h
        .column(scope().as_ref(), [key("a"), key("b")])
        .expect("field resolved");
    match fv {
        shamir_query_types::filter::FilterValue::QueryRef { reference } => {
            assert_eq!(reference.op, OpSlot(3));
            // The handle resolves over all rows of its slot result first.
            assert_eq!(
                reference.steps,
                vec![
                    shamir_query_types::read::NavStep::All,
                    shamir_query_types::read::NavStep::Field(fid("a")),
                    shamir_query_types::read::NavStep::Field(fid("b"))
                ],
            );
        }
        other => panic!("expected QueryRef, got {other:?}"),
    }
}

#[test]
fn handle_row_field() {
    let h = Handle {
        alias: "users".into(),
        slot: 1,
    };
    let fv = h
        .row(2)
        .field(scope().as_ref(), [key("id")])
        .expect("field resolved");
    match fv {
        shamir_query_types::filter::FilterValue::QueryRef { reference } => {
            assert_eq!(reference.op, OpSlot(1));
            assert_eq!(
                reference.steps,
                vec![
                    shamir_query_types::read::NavStep::Index(2),
                    shamir_query_types::read::NavStep::Field(fid("id")),
                ],
            );
        }
        other => panic!("expected QueryRef, got {other:?}"),
    }
}

#[test]
fn handle_row_get() {
    let h = Handle {
        alias: "users".into(),
        slot: 1,
    };
    let fv = h.row(2).get();
    match fv {
        shamir_query_types::filter::FilterValue::QueryRef { reference } => {
            assert_eq!(reference.op, OpSlot(1));
            assert_eq!(
                reference.steps,
                vec![shamir_query_types::read::NavStep::Index(2)]
            );
        }
        other => panic!("expected QueryRef, got {other:?}"),
    }
}

#[test]
fn handle_first_field() {
    let h = Handle {
        alias: "users".into(),
        slot: 2,
    };
    let fv = h
        .first()
        .field(scope().as_ref(), [key("id")])
        .expect("field resolved");
    match fv {
        shamir_query_types::filter::FilterValue::QueryRef { reference } => {
            assert_eq!(reference.op, OpSlot(2));
            assert_eq!(
                reference.steps,
                vec![
                    shamir_query_types::read::NavStep::Index(0),
                    shamir_query_types::read::NavStep::Field(fid("id")),
                ],
            );
        }
        other => panic!("expected QueryRef, got {other:?}"),
    }
}

#[test]
fn handle_all() {
    let h = Handle {
        alias: "users".into(),
        slot: 4,
    };
    let fv = h.all();
    assert_eq!(fv, qref_all(4));
}

// ============================================================================
// Two-query dependency via handle
// ============================================================================

#[test]
fn two_query_dependency_via_handle() {
    let mut b = Batch::new();
    let users = b.try_query("users", q("users").select(["id"])).unwrap();
    b.try_query(
        "orders",
        q("orders").where_in(
            "user_id",
            [users
                .column(scope().as_ref(), [key("id")])
                .expect("field resolved")],
        ),
    )
    .unwrap();
    let req = b.try_build().unwrap();

    let orders = match &req.queries[&OpSlot(1)].op {
        BatchOp::Read(rq) => rq,
        other => panic!("expected read, got {other:?}"),
    };
    let r#where = orders.r#where.as_ref().expect("where clause");
    match r#where {
        shamir_query_types::filter::Filter::In { field, values, .. } => {
            assert_eq!(field, &FieldTarget::Source(path(&["user_id"])));
            assert_eq!(values.len(), 1);
            match &values[0] {
                shamir_query_types::filter::FilterValue::QueryRef { reference } => {
                    assert_eq!(reference.op, OpSlot(0));
                    assert_eq!(
                        reference.steps,
                        vec![
                            shamir_query_types::read::NavStep::All,
                            shamir_query_types::read::NavStep::Field(fid("id")),
                        ],
                    );
                }
                other => panic!("expected QueryRef, got {other:?}"),
            }
        }
        other => panic!("expected In filter, got {other:?}"),
    }
}

// ============================================================================
// query_silent → return_result: false
// ============================================================================

#[test]
fn query_silent_return_result_false() {
    let mut b = Batch::new();
    b.try_query_silent("helper", q("temp")).unwrap();
    let req = b.build();
    assert!(!req.queries[&OpSlot(0)].return_result);
}

#[test]
fn query_return_result_true_by_default() {
    let mut b = Batch::new();
    b.try_query("main", q("users")).unwrap();
    let req = b.build();
    assert!(req.queries[&OpSlot(0)].return_result);
}

// ============================================================================
// Batch config: transactional + isolation + durability + return_only + named
// ============================================================================

#[test]
fn batch_config_full() {
    let mut b = Batch::named("my_batch");
    b.id(42);
    b.transactional();
    b.isolation(Isolation::Serializable);
    b.durability(Durability::Synced);
    let _x = b.try_query("x", q("users")).unwrap();
    b.return_only(["x"]);
    let req = b.build();
    assert_eq!(req.name, Some("my_batch".to_string()));
    assert_eq!(req.id, 42);
    assert!(req.transactional);
    assert_eq!(
        req.isolation,
        Some(shamir_query_types::batch::IsolationLevel::Serializable)
    );
    assert_eq!(
        req.durability,
        Some(shamir_query_types::batch::RequestDurability::Synced)
    );
    assert!(!req.return_all);
    // FK1 row 7: return_only travels as numeric op slots.
    assert_eq!(req.return_only, Some(vec![OpSlot(0)]));
}

#[test]
fn batch_config_return_all_resets_return_only() {
    let mut b = Batch::new();
    b.return_only(["a"]);
    assert!(!b.build().return_all);
    b.return_all();
    let req = b.build();
    assert!(req.return_all);
    assert!(req.return_only.is_none());
}

#[test]
fn batch_isolation_snapshot() {
    let mut b = Batch::new();
    b.isolation(Isolation::Snapshot);
    assert_eq!(
        b.build().isolation,
        Some(shamir_query_types::batch::IsolationLevel::Snapshot)
    );
}

#[test]
fn batch_durability_buffered() {
    let mut b = Batch::new();
    b.durability(Durability::Buffered);
    assert_eq!(
        b.build().durability,
        Some(shamir_query_types::batch::RequestDurability::Buffered)
    );
}

// ============================================================================
// Write entries land under the right BatchOp
// ============================================================================

#[test]
fn insert_entry() {
    let mut b = Batch::new();
    let ins = write::insert("users")
        .row(doc().set("name", "Alice").unwrap())
        .build(scope().as_ref())
        .unwrap();
    b.insert("ins", ins);
    let req = b.build();
    match &req.queries[&OpSlot(0)].op {
        BatchOp::Insert(op) => {
            assert_eq!(op.insert_into.table, "users");
            assert_eq!(op.records_idmsgpack.len(), 1);
        }
        other => panic!("expected insert, got {other:?}"),
    }
}

#[test]
fn update_entry() {
    let mut b = Batch::new();
    let upd = write::update("users")
        .where_(filter::eq(scope().as_ref(), "id", 1).expect("field resolved"))
        .set(doc().set("name", "Bob").unwrap())
        .scoped(scope());
    b.try_update("upd", upd).unwrap();
    let req = b.build();
    match &req.queries[&OpSlot(0)].op {
        BatchOp::Update(op) => {
            assert_eq!(op.update.table, "users");
            assert!(op.where_clause.is_some());
        }
        other => panic!("expected update, got {other:?}"),
    }
}

#[test]
fn upsert_entry() {
    let mut b = Batch::new();
    let ups = write::upsert("cache")
        .key_scalar("k1")
        .value(doc().set("v", 42).unwrap())
        .scoped(scope());
    b.try_upsert("ups", ups).unwrap();
    let req = b.build();
    match &req.queries[&OpSlot(0)].op {
        BatchOp::Set(op) => {
            assert_eq!(op.set.table, "cache");
            assert_eq!(op.key, DVal::String("k1".into()));
        }
        other => panic!("expected set, got {other:?}"),
    }
}

#[test]
fn delete_entry() {
    let mut b = Batch::new();
    let del = write::delete("sessions")
        .where_(filter::eq(scope().as_ref(), "expired", true).expect("field resolved"));
    b.try_delete("del", del).unwrap();
    let req = b.build();
    match &req.queries[&OpSlot(0)].op {
        BatchOp::Delete(op) => {
            assert_eq!(op.delete_from.table, "sessions");
            assert!(matches!(
                op.where_clause,
                shamir_query_types::filter::Filter::Eq { .. }
            ));
        }
        other => panic!("expected delete, got {other:?}"),
    }
}

// ============================================================================
// $query ref inside a write Doc via set
// ============================================================================

#[test]
fn query_ref_in_write_doc_via_set_expr() {
    let mut b = Batch::new();
    let users = b.try_query("users", q("users").select(["id"])).unwrap();
    let user_ref = users
        .row(0)
        .field(scope().as_ref(), [key("id")])
        .expect("field resolved");
    b.insert(
        "orders",
        write::insert("orders")
            .row(
                doc()
                    .set("product", "widget")
                    .unwrap()
                    .set("user_id", user_ref)
                    .unwrap(),
            )
            .build(scope().as_ref())
            .unwrap(),
    );
    let req = b.build();

    let row: DVal = match &req.queries[&OpSlot(1)].op {
        BatchOp::Insert(op) => {
            assert_eq!(op.records_idmsgpack.len(), 1);
            shamir_query_types::wire::codec::wire_decode(op.records_idmsgpack[0].as_ref()).unwrap()
        }
        other => panic!("expected insert, got {other:?}"),
    };
    match row {
        DVal::Map(fields) => {
            assert_eq!(
                fields.get(&fid("product")),
                Some(&DVal::String("widget".into()))
            );
            // The executable template survives the record encoding as an EXT.
            match fields.get(&fid("user_id")) {
                Some(DVal::Executable(shamir_query_types::filter::FilterValue::QueryRef {
                    reference,
                })) => {
                    assert_eq!(reference.op, OpSlot(0));
                    assert_eq!(
                        reference.steps,
                        vec![
                            shamir_query_types::read::NavStep::Index(0),
                            shamir_query_types::read::NavStep::Field(fid("id")),
                        ],
                    );
                }
                other => panic!("expected executable query ref, got {other:?}"),
            }
        }
        other => panic!("expected record map, got {other:?}"),
    }
}

// ============================================================================
// try_build — happy path
// ============================================================================

#[test]
fn try_build_happy_path() {
    let mut b = Batch::new();
    let users = b.try_query("users", q("users")).unwrap();
    b.try_query(
        "orders",
        q("orders").where_in(
            "uid",
            [users
                .column(scope().as_ref(), [key("id")])
                .expect("field resolved")],
        ),
    )
    .unwrap();
    let result = b.try_build();
    assert!(result.is_ok());
}

// ============================================================================
// try_build — UnknownAlias
// ============================================================================

#[test]
fn try_build_unknown_alias() {
    let mut b = Batch::new();
    // Inject a raw qref to an op slot never declared in the batch.
    b.try_query("orders", q("orders").where_eq("uid", qref_all(7)))
        .unwrap();
    let result = b.try_build();
    assert!(result.is_err());
    match result.unwrap_err() {
        BuildError::UnknownAlias {
            alias,
            referenced_by,
        } => {
            assert_eq!(alias, "op slot 7");
            assert_eq!(referenced_by, "orders");
        }
        other => panic!("expected UnknownAlias, got {:?}", other),
    }
}

// ============================================================================
// try_build — SelfReference
// ============================================================================

#[test]
fn try_build_self_reference() {
    let mut b = Batch::new();
    b.try_query("self_ref", q("t").where_eq("x", qref_all(0)))
        .unwrap();
    let result = b.try_build();
    assert!(result.is_err());
    match result.unwrap_err() {
        BuildError::SelfReference { alias } => {
            assert_eq!(alias, "self_ref");
        }
        other => panic!("expected SelfReference, got {:?}", other),
    }
}

// ============================================================================
// try_build — typed $query-ref walk: SELECT function args and GROUP BY HAVING
// ============================================================================

/// A `$query` ref inside a `SelectItem::Function`'s `args` (a dynamic
/// per-record scalar function argument) must still resolve like any other
/// `$query` ref — this exercises `collect_select_refs`, a code path with no
/// prior test coverage before #1093 added the typed walk.
#[test]
fn try_build_finds_query_ref_inside_select_function_args() {
    let mut b = Batch::new();
    let _users = b.try_query("users", q("users")).unwrap();
    b.try_query(
        "orders",
        q("orders").select([crate::select::func("strings/upper", [qref_all(9)], 0)]),
    )
    .unwrap();
    let result = b.try_build();
    assert!(result.is_err());
    match result.unwrap_err() {
        BuildError::UnknownAlias {
            alias,
            referenced_by,
        } => {
            assert_eq!(alias, "op slot 9");
            assert_eq!(referenced_by, "orders");
        }
        other => panic!("expected UnknownAlias, got {:?}", other),
    }
}

/// A `$query` ref inside a `GROUP BY ... HAVING` clause must still resolve —
/// exercises `collect_read_query_refs`'s `group_by.having` branch.
#[test]
fn try_build_finds_query_ref_inside_group_by_having() {
    let mut b = Batch::new();
    b.try_query(
        "orders",
        q("orders")
            .group_by("uid")
            .having(filter::eq(scope().as_ref(), "total", qref_all(9)).expect("field resolved")),
    )
    .unwrap();
    let result = b.try_build();
    assert!(result.is_err());
    match result.unwrap_err() {
        BuildError::UnknownAlias {
            alias,
            referenced_by,
        } => {
            assert_eq!(alias, "op slot 9");
            assert_eq!(referenced_by, "orders");
        }
        other => panic!("expected UnknownAlias, got {:?}", other),
    }
}

// ============================================================================
// try_build — SerializationFailed (#1083): the typed error is sound
// ============================================================================

#[test]
fn build_error_serialization_failed_display() {
    let err = BuildError::SerializationFailed {
        alias: "bad_entry".to_string(),
        reason: "simulated codec failure".to_string(),
    };
    let msg = err.to_string();
    assert!(msg.contains("bad_entry"));
    assert!(msg.contains("simulated codec failure"));
}

// ============================================================================
// op / op_silent escape hatches
// ============================================================================

#[test]
fn op_escape_hatch() {
    let mut b = Batch::new();
    let rq = q("users").build().unwrap();
    b.op("esc", BatchOp::Read(rq));
    let req = b.build();
    let entry = &req.queries[&OpSlot(0)];
    assert!(entry.return_result);
    match &entry.op {
        BatchOp::Read(rq) => assert_eq!(rq.from.table, "users"),
        other => panic!("expected read, got {other:?}"),
    }
}

#[test]
fn op_silent_escape_hatch() {
    let mut b = Batch::new();
    let rq = q("users").build().unwrap();
    b.op_silent("esc", BatchOp::Read(rq));
    let req = b.build();
    assert!(!req.queries[&OpSlot(0)].return_result);
}

// ============================================================================
// Default / new behaviour
// ============================================================================

#[test]
fn batch_new_defaults() {
    let b = Batch::new();
    let req = b.build();
    assert_eq!(req.id, 0);
    assert!(req.name.is_none());
    assert!(!req.transactional);
    assert!(req.isolation.is_none());
    assert!(req.durability.is_none());
    assert!(req.queries.is_empty());
    assert!(req.return_all);
    assert!(req.return_only.is_none());
    // FK1 §B tombstones: no ambient interner delta channel; the §B.6 scope
    // fence is mandatory on the wire and supplied by the caller (empty here).
    assert!(req.interner_epochs.is_empty());
    assert!(req.scopes.is_empty());
}

#[test]
fn batch_default_matches_new() {
    let a = Batch::new().build();
    let b = Batch::default().build();
    assert_eq!(a, b);
}

// ============================================================================
// BatchRequest round-trip (serialize → deserialize via msgpack)
// ============================================================================

#[test]
fn batch_request_round_trip() {
    let mut b = Batch::named("rt");
    b.id(1);
    b.transactional();
    b.isolation(Isolation::Serializable);
    b.durability(Durability::Synced);
    let users = b
        .try_query("users", q("users").select(["id", "name"]))
        .unwrap();
    b.try_query(
        "orders",
        q("orders").where_in(
            "user_id",
            [users
                .column(scope().as_ref(), [key("id")])
                .expect("field resolved")],
        ),
    )
    .unwrap();
    let req = b.build();
    // FK1: FieldId only serializes under the numeric wire codec.
    let bytes = shamir_query_types::wire::codec::wire_encode(&req).unwrap();
    let req2: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    // FK1: `name` is client-side debug metadata and is not part of the
    // wire format; the decoded request carries no name.
    assert_eq!(req.name, Some("rt".to_owned()));
    assert_eq!(req2.name, None);
    assert_eq!(req.id, req2.id);
    assert_eq!(req.transactional, req2.transactional);
    assert_eq!(req.isolation, req2.isolation);
    assert_eq!(req.durability, req2.durability);
    assert_eq!(req.return_all, req2.return_all);
    assert_eq!(req.queries.len(), req2.queries.len());
    assert_eq!(req.queries[&OpSlot(0)], req2.queries[&OpSlot(0)]);
    assert_eq!(req.queries[&OpSlot(1)], req2.queries[&OpSlot(1)]);
}

// ============================================================================
// Limits config
// ============================================================================

#[test]
fn batch_custom_limits() {
    let mut b = Batch::new();
    let custom = BatchLimits {
        max_queries: 5,
        max_dependency_depth: 3,
        max_execution_time_secs: 10,
        max_result_size: 1024,
        max_nesting_depth: 4,
        max_iterations: 1000,
        ..BatchLimits::default()
    };
    b.limits(custom.clone());
    let req = b.build();
    assert_eq!(req.limits.max_queries, 5);
    assert_eq!(req.limits.max_dependency_depth, 3);
}

// ============================================================================
// Handle alias() accessor and numeric slot()
// ============================================================================

#[test]
fn handle_alias_bare() {
    let mut b = Batch::new();
    let h = b.try_query("my_query", q("t")).unwrap();
    assert_eq!(h.alias(), "my_query");
    assert_eq!(h.slot(), 0);
}

// ============================================================================
// IntoBatchOp: raw DTO types
// ============================================================================

#[test]
fn into_batch_op_insert_op() {
    let op = write::insert("t")
        .row(doc().set("a", 1).unwrap())
        .build(scope().as_ref())
        .unwrap();
    let batch_op = shamir_query_types::batch::BatchOp::from(op);
    match batch_op {
        shamir_query_types::batch::BatchOp::Insert(_) => {}
        _ => panic!("expected Insert"),
    }
}

#[test]
fn into_batch_op_update_op() {
    let op = write::update("t")
        .where_(filter::eq(scope().as_ref(), "id", 1).expect("field resolved"))
        .set(doc().set("x", 2).unwrap())
        .scoped(scope())
        .build()
        .unwrap();
    let batch_op = shamir_query_types::batch::BatchOp::from(op);
    match batch_op {
        shamir_query_types::batch::BatchOp::Update(_) => {}
        _ => panic!("expected Update"),
    }
}

#[test]
fn into_batch_op_set_op() {
    let op = write::upsert("t")
        .key_scalar("k")
        .value(doc().set("v", 1).unwrap())
        .scoped(scope())
        .build()
        .unwrap();
    let batch_op = shamir_query_types::batch::BatchOp::from(op);
    match batch_op {
        shamir_query_types::batch::BatchOp::Set(_) => {}
        _ => panic!("expected Set"),
    }
}

#[test]
fn into_batch_op_delete_op() {
    let op = write::delete("t")
        .where_(filter::eq(scope().as_ref(), "id", 1).expect("field resolved"))
        .build()
        .unwrap();
    let batch_op = shamir_query_types::batch::BatchOp::from(op);
    match batch_op {
        shamir_query_types::batch::BatchOp::Delete(_) => {}
        _ => panic!("expected Delete"),
    }
}

// ============================================================================
// name() setter vs named() constructor
// ============================================================================

#[test]
fn name_setter() {
    let mut b = Batch::new();
    b.name("late_name");
    assert_eq!(b.build().name, Some("late_name".to_string()));
}

// ============================================================================
// RowRef nested field
// ============================================================================

#[test]
fn row_ref_nested_field() {
    let h = Handle {
        alias: "q".into(),
        slot: 5,
    };
    let fv = h
        .row(1)
        .field(scope().as_ref(), [key("addr"), key("zip")])
        .expect("field resolved");
    match fv {
        shamir_query_types::filter::FilterValue::QueryRef { reference } => {
            assert_eq!(reference.op, OpSlot(5));
            assert_eq!(
                reference.steps,
                vec![
                    shamir_query_types::read::NavStep::Index(1),
                    shamir_query_types::read::NavStep::Field(fid("addr")),
                    shamir_query_types::read::NavStep::Field(fid("zip")),
                ],
            );
        }
        other => panic!("expected QueryRef, got {other:?}"),
    }
}

// ============================================================================
// §B.6 scope fence / interner_epochs tombstone: the scope fence is mandatory
// on the wire and supplied by the caller; interner_epochs is the retired
// ambient delta channel and is always empty.
// ============================================================================

#[test]
fn scopes_default_empty_and_settable() {
    let mut b = Batch::new();
    b.try_query("u", q("users")).unwrap();
    let req = b.build();
    assert!(req.scopes.is_empty());
    b.scopes([ScopeTable {
        repo: "users".to_owned(),
        incarnation: vec![0xAB; 16],
    }]);
    let req = b.build();
    assert_eq!(req.scopes.len(), 1);
    assert_eq!(req.scopes[0].repo, "users");
    assert!(req.interner_epochs.is_empty());

    // Member-13 wire roundtrip: the scope fence must survive the numeric
    // wire codec unchanged.
    let bytes = shamir_query_types::wire::codec::wire_encode(&req).expect("wire encode");
    let back: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back.scopes, req.scopes);
}

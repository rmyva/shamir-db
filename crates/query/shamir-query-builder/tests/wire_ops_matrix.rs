//! Shared first-party operation wire matrix and DTO round trips.

//! Scenario note: the old name-keyed JSON fixture expectations
//! (`fixtures/wire_ops_matrix.json`) are superseded by the FK1 numeric
//! grammar; each scenario below is built with an explicit test dictionary
//! scope and pinned through this crate's numeric wire codec.

use std::rc::Rc;

use serde_json::{json, Value};
use shamir_query_builder::{
    batch::Batch, ddl, filter, write, EventMask, Query, SourceBuilder, Subscribe,
};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::read::{FieldId, IdPath, OpSlot};
use shamir_query_types::WriteOp;

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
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

impl shamir_query_builder::dict::FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, shamir_query_builder::dict::DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn shamir_query_builder::dict::FieldResolver> {
    Rc::new(TestDict)
}

fn sc() -> &'static dyn shamir_query_builder::dict::FieldResolver {
    &TestDict
}

/// Scoped leaf equality (returns the built `Filter`).
fn feq(
    field: &str,
    value: impl Into<shamir_query_types::filter::FilterValue>,
) -> shamir_query_types::filter::Filter {
    filter::eq(sc(), field, value).expect("field resolved")
}

fn rust_op(name: &str) -> Option<BatchOp> {
    let op = match name {
        "read_complex" => BatchOp::Read(
            Query::from("users")
                .with_scope(scope())
                .select(["name"])
                .where_(filter::and([
                    feq("active", true),
                    filter::or([
                        filter::in_(sc(), "role", ["admin", "user"]).expect("field resolved"),
                        filter::not(filter::like(sc(), "name", "x%").expect("field resolved")),
                        filter::regex(sc(), "name", "^A").expect("field resolved"),
                    ]),
                ]))
                .group_by("name")
                .having(feq("active", true))
                .order_by_desc("name")
                .limit(10)
                .offset(2)
                .build()
                .unwrap(),
        ),
        "read_page" => BatchOp::Read(
            Query::from("users")
                .with_scope(scope())
                .select(["name"])
                .page(2, 25)
                .build()
                .unwrap(),
        ),
        "insert" => BatchOp::Insert(
            write::insert("users")
                .row(write::doc().set("name", "Ada").unwrap())
                .build(sc())
                .unwrap(),
        ),
        "insert_on_conflict_select" => BatchOp::Insert(
            write::insert("tags")
                .row(write::doc().set("name", "gold").unwrap())
                .on_conflict_select(sc(), ["name"])
                .unwrap()
                .build(sc())
                .unwrap(),
        ),
        "update" => BatchOp::Update(
            write::update("users")
                .set(write::doc().set("name", "Ada").unwrap())
                .where_(feq("id", 1))
                .expected_version(7)
                .scoped(scope())
                .build()
                .unwrap(),
        ),
        "delete" => BatchOp::Delete(write::delete("users").where_(feq("id", 1)).build().unwrap()),
        "upsert" => BatchOp::Set(
            write::upsert("users")
                .key(write::doc().set("id", 1).unwrap())
                .value(write::doc().set("name", "Ada").unwrap())
                .scoped(scope())
                .build()
                .unwrap(),
        ),
        "create_table" => ddl::create_table("users").if_not_exists().build(),
        "drop_index" => ddl::drop_index("idx", "users")
            .hmac("aa")
            .if_exists()
            .build()
            .unwrap(),
        "rename_table" => ddl::rename_table("users", "people").build(),
        "get_schema" => ddl::get_table_schema("users").build(),
        "remove_schema_rule" => ddl::remove_schema_rule("users", ["name"])
            .build(sc())
            .expect("field resolved"),
        "add_schema_rule" => ddl::add_schema_rule("users")
            .rule(ddl::field(["email"]).string().required().max_len(255))
            .build(sc())
            .unwrap(),
        "set_schema" => ddl::set_table_schema("users")
            .rules([ddl::field(["email"])
                .string()
                .required()
                .build(sc())
                .expect("field rule builds")])
            .expected_version(3)
            .build(),
        "create_validator" => ddl::create_validator("validate")
            .source("source")
            .build()
            .unwrap(),
        "bind_validator" => ddl::bind_validator("validate", "users")
            .db("app")
            .ops([WriteOp::Insert, WriteOp::Update])
            .priority(1600)
            .build(),
        "unbind_validator" => ddl::unbind_validator("validate", "users").db("app").build(),
        "drop_validator" => ddl::drop_validator("validate")
            .hmac("aa")
            .if_exists()
            .build()
            .unwrap(),
        "rename_validator" => ddl::rename_validator("validate", "validate2"),
        "list_validators" => ddl::list_validators("users").db("app").build(),
        "call" => {
            let mut batch = Batch::new();
            batch.call("c", "proc", [1]);
            batch.build().queries[&OpSlot(0)].op.clone()
        }
        "sub_batch_rust" => {
            let mut inner = Batch::new();
            inner.id(1);
            let mut bind = shamir_query_builder::shamir_collections::new_map::<
                shamir_query_types::read::BindingSlot,
                shamir_query_types::filter::FilterValue,
            >();
            bind.insert(shamir_query_types::read::BindingSlot(0), 1.into());
            let mut outer = Batch::new();
            outer.sub_batch("nested", inner.build(), bind);
            outer.build().queries[&OpSlot(0)].op.clone()
        }
        "for_each_rust" => {
            let mut inner = Batch::new();
            inner.id(1);
            let mut outer = Batch::new();
            outer.for_each(
                "loop",
                vec![
                    shamir_query_builder::val::lit(1),
                    shamir_query_builder::val::lit(2),
                ],
                0, // BindingSlot(0) carries the loop row
                inner.build(),
            );
            outer.build().queries[&OpSlot(0)].op.clone()
        }
        "subscribe" => BatchOp::Subscribe(
            Subscribe::source(SourceBuilder::table("users").events(EventMask::Put).build())
                .deliver_keys()
                .with_initial()
                .from_version(7)
                .build(),
        ),
        _ => return None,
    };
    Some(op)
}

fn rust_request() -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(1);
    let first = batch.insert(
        "first",
        write::insert("users")
            .row(write::doc().set("name", "Ada").unwrap())
            .build(sc())
            .unwrap(),
    );
    let second = batch.op_silent(
        "second",
        shamir_query_builder::CallOp {
            call: "proc".to_owned(),
            params: vec![1.into()],
            repo: "main".to_owned(),
        },
    );
    batch
        .after(&second, &first)
        .when(&second, filter::value_eq(1, 1));
    let limits = shamir_query_types::batch::BatchLimits {
        max_queries: 20,
        ..Default::default()
    };
    batch.limits(limits);
    batch.build()
}

fn rust_atomic_abort_request() -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(1).transactional();
    let guarded = batch.insert(
        "guarded",
        write::insert("users")
            .row(write::doc().set("name", "Ada").unwrap())
            .build(sc())
            .unwrap(),
    );
    batch
        .when(&guarded, filter::value_eq(1, 1))
        .abort_on_skip(&guarded);
    batch.build()
}

// The #2196 get-or-create op must lower textual conflict targets through
// the dictionary scope and encode the row as one id-keyed storage record.
#[test]
fn insert_on_conflict_select_builder_numeric_wire() {
    let op = rust_op("insert_on_conflict_select").expect("scenario present");
    let BatchOp::Insert(insert) = &op else {
        panic!("expected insert");
    };
    // Conflict target lowered through the dictionary scope.
    let conflict = insert.on_conflict.as_ref().expect("on_conflict present");
    assert_eq!(conflict.target, vec![path(&["name"])]);
    assert_eq!(
        conflict.action,
        shamir_query_types::write::ConflictAction::Select
    );
    // Row record decodes to the id-keyed literal document.
    let row: shamir_query_types::write::DVal =
        shamir_query_types::wire::codec::wire_decode(insert.records_idmsgpack[0].as_ref())
            .expect("record decodes");
    let shamir_query_types::write::DVal::Map(m) = row else {
        panic!("expected record map, got {row:?}");
    };
    assert_eq!(
        m.get(&fid("name")),
        Some(&shamir_query_types::write::DVal::String("gold".into()))
    );
    // The typed op round-trips byte-stable through the numeric wire codec.
    let bytes = shamir_query_types::wire::codec::wire_encode(&op).expect("wire encode");
    let back: BatchOp = shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, op);
}

#[test]
fn unknown_operation_key_is_rejected_by_both_decoders() {
    // Numeric-grammar insert shape: an unknown key must be refused by the
    // strict typed decode on both the serde-JSON and msgpack paths.
    let wire = json!({
        "insert_into": "users",
        "records_idmsgpack": [],
        "unexpected_key": 1
    });
    let bytes = rmp_serde::to_vec_named(&wire).expect("encode fixture");
    let json_err = serde_json::from_value::<BatchOp>(wire)
        .unwrap_err()
        .to_string();
    let msgpack_err = rmp_serde::from_slice::<BatchOp>(&bytes)
        .unwrap_err()
        .to_string();
    assert!(
        json_err.contains("unexpected_key") || json_err.contains("unknown"),
        "{json_err}"
    );
    assert!(
        msgpack_err.contains("unexpected_key") || msgpack_err.contains("unknown"),
        "{msgpack_err}"
    );
}

// The filter family stays lenient (shared with persisted defaults), so there
// the round trip is what exposes a key the DTO would silently drop.
#[test]
fn unknown_key_in_lenient_filter_is_detected_by_round_trip() {
    let wire = json!({
        "from": "users",
        "where": {
            "op": "eq",
            "field": ["id"],
            "value": 1,
            "unexpected_key": 1
        }
    });
    let bytes = rmp_serde::to_vec_named(&wire).expect("encode fixture");
    let json: shamir_query_types::read::ReadQuery =
        serde_json::from_value(wire.clone()).expect("JSON read query");
    let msgpack: shamir_query_types::read::ReadQuery =
        rmp_serde::from_slice(&bytes).expect("msgpack read query");
    // Both decoders drop the unexpected key: the decoded where clause equals
    // the clean Eq shape.
    let clean: shamir_query_types::filter::Filter = serde_json::from_value(json!({
        "op": "eq",
        "field": ["id"],
        "value": 1
    }))
    .expect("clean filter");
    assert_eq!(json.r#where, Some(clean.clone()));
    assert_eq!(msgpack.r#where, Some(clean));
}

#[test]
fn existing_create_index_matrix_round_trips_without_dropped_keys() {
    let matrix: Value =
        serde_json::from_str(include_str!("fixtures/create_index_matrix.json")).unwrap();
    for case in matrix["cases"].as_array().unwrap() {
        if case["expect"] != "accept" {
            continue;
        }
        let hex = case["wire_hex"].as_str().unwrap();
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let wire: Value = rmp_serde::from_slice(&bytes).unwrap();
        // Named decode → re-encode must not drop any keys.
        let decoded: Value = rmp_serde::from_slice::<BatchOp>(&bytes)
            .map(|op| serde_json::to_value(op).unwrap())
            .or_else(|_| {
                rmp_serde::from_slice::<BatchRequest>(&bytes)
                    .map(|r| serde_json::to_value(r).unwrap())
            })
            .expect("decode fixture op or request");
        assert_eq!(decoded, wire, "{}", case["name"]);
    }
}

/// Scenario inventory: every matrix scenario has a typed builder.
#[test]
fn scenario_inventory_is_complete() {
    let names = [
        "read_complex",
        "read_page",
        "insert",
        "insert_on_conflict_select",
        "update",
        "delete",
        "upsert",
        "create_table",
        "drop_index",
        "rename_table",
        "get_schema",
        "remove_schema_rule",
        "add_schema_rule",
        "set_schema",
        "create_validator",
        "bind_validator",
        "unbind_validator",
        "drop_validator",
        "rename_validator",
        "list_validators",
        "call",
        "subscribe",
        "sub_batch_rust",
        "for_each_rust",
    ];
    for name in names {
        assert!(rust_op(name).is_some(), "scenario {name} has no builder");
    }
}

/// Every builder scenario must round-trip byte-stable through the crate's
/// NUMERIC wire codec.
#[test]
fn builder_scenarios_round_trip_numeric_wire() {
    for name in [
        "read_complex",
        "read_page",
        "insert",
        "insert_on_conflict_select",
        "update",
        "delete",
        "upsert",
        "create_table",
        "drop_index",
        "rename_table",
        "get_schema",
        "remove_schema_rule",
        "add_schema_rule",
        "set_schema",
        "create_validator",
        "bind_validator",
        "unbind_validator",
        "drop_validator",
        "rename_validator",
        "list_validators",
        "call",
        "subscribe",
        "sub_batch_rust",
        "for_each_rust",
    ] {
        let op = rust_op(name).expect("missing Rust builder");
        let bytes = shamir_query_types::wire::codec::wire_encode(&op).expect("wire encode");
        let back: BatchOp =
            shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
        assert_eq!(back, op, "{name}: numeric wire round-trip mismatch");
    }
}

/// The typed request scenarios: explicit ordering/guard/abort edges travel
/// as numeric op slots and survive the numeric wire codec.
#[test]
fn request_scenarios_preserve_edges_and_flags() {
    // batch_rust scenario: silent second entry ordered after first.
    let req = rust_request();
    assert_eq!(req.id, 1);
    assert_eq!(req.queries.len(), 2);
    let second = &req.queries[&OpSlot(1)];
    assert!(!second.return_result);
    assert_eq!(second.after, vec![OpSlot(0)]);
    assert!(second.when.is_some());
    assert_eq!(req.limits.max_queries, 20);
    let bytes = shamir_query_types::wire::codec::wire_encode(&req).expect("wire encode");
    let back: BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, req);

    // entry_abort_on_skip_tx scenario: transactional + abort_on_skip.
    let abort = rust_atomic_abort_request();
    assert!(abort.transactional);
    let guarded = &abort.queries[&OpSlot(0)];
    assert!(guarded.return_result);
    assert!(guarded.abort_on_skip);
    assert!(guarded.when.is_some());
    let bytes = shamir_query_types::wire::codec::wire_encode(&abort).expect("wire encode");
    let back: BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, abort);
}

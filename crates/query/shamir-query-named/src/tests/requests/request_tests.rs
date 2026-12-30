//! Every positive case against the builder and the server's decoder, one test
//! per topic.

use std::cell::Cell;

use crate::lower::TARGET_READS;
use crate::parse;
use crate::tests::cases::{
    admin, batches, ddl, filters, migrations, names_for, reads, request_of, roots, streams, writes,
    Case,
};

fn check(cases: Vec<Case>) {
    for case in cases {
        case.check();
    }
}

#[test]
fn ddl_operations() {
    check(ddl());
}

#[test]
fn administration_operations() {
    check(admin());
}

#[test]
fn application_schema_operations() {
    check(migrations());
}

#[test]
fn filters_and_values() {
    check(filters());
}

#[test]
fn reads_with_every_clause() {
    check(reads());
}

#[test]
fn writes_and_their_data() {
    check(writes());
}

#[test]
fn batches_and_nested_bodies() {
    check(batches());
}

#[test]
fn subscriptions() {
    check(streams());
}

#[test]
fn request_roots() {
    check(roots());
}

/// Both walks are one: a second parse and encode of the same text gives the
/// same bytes, whatever the order of the members.
#[test]
fn the_order_of_members_does_not_change_the_bytes() {
    let ordered = Case::vector(
        "dbrequest-get-ddl-op-status",
        r#"{
            "op_id": "op-1",
            "table": "users",
            "repo": "main",
            "db": "db0",
            "op": "get_ddl_op_status"
        }"#,
    );
    ordered.check();
}

/// The entry a `$query` names may be of any size and is not checked yet: it is
/// read once in a walk, not for every reference and every step.
#[test]
fn a_target_is_read_once() {
    let reference = r#"{"$query": "b", "path": "c[0].x"}"#;
    let named = request_of(&format!(
        r#"{{
            "a": {{"from": "t", "where": {{"op": "in", "field": ["x"], "values": [{}]}}}},
            "b": {{
                "batch": {{
                    "id": 1,
                    "queries": {{
                        "c": {{"from": "t"}},
                        "d": {{"from": "t"}}
                    }}
                }}
            }}
        }}"#,
        vec![reference; 500].join(", ")
    ));
    let start = TARGET_READS.with(Cell::get);
    let request = parse(named.as_bytes()).unwrap();
    // `b` and the two operations inside it.
    assert_eq!(TARGET_READS.with(Cell::get) - start, 3);
    request.encode(&names_for(request.wanted())).unwrap();
    assert_eq!(TARGET_READS.with(Cell::get) - start, 6);
}

//! Every positive case against the builder and the server's decoder, one test
//! per topic.

use crate::tests::cases::{
    admin, batches, ddl, filters, migrations, reads, roots, streams, writes, Case,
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

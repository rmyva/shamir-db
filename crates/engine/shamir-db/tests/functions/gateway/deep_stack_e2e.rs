//! The deepest engine path a guest reaches from its own deepest stack: a
//! recursing function runs `db_execute` with a filter at the nesting limit, on
//! a table with a WASM validator and a foreign key. An overflow of the call's
//! stack aborts the process, so passing is the assertion.

use shamir_db::engine::validator::WriteOp;
use shamir_db::shamir_db::FunctionSource;
use shamir_db::ShamirDb;
use shamir_engine::function::{CreateFunctionOptions, Params};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::filter::{eq, not};
use shamir_query_builder::query::Query;
use shamir_query_builder::write::{doc, insert, update};
use shamir_query_types::filter::MAX_FILTER_DEPTH;
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::codec::wire_encode;

use crate::row_util::ScopeFieldIds;
use crate::scope_util::field_scope;

/// Frames of the guest's own recursion, within its 512 KiB of stack.
const GUEST_FRAMES: u32 = 3_000;

const ACCEPT_WAT: &str = r#"
(module
  (memory (export "memory") 2)
  (data (i32.const 512) "\c0")
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (i64.or (i64.shl (i64.const 512) (i64.const 32)) (i64.const 1)))
)
"#;

/// Recurses `GUEST_FRAMES` deep, then sends `request` through `db_execute`.
fn recursing_guest(request: &[u8]) -> Vec<u8> {
    let data: String = request.iter().map(|b| format!("\\{b:02x}")).collect();
    let len = request.len();
    let wat = format!(
        r#"
(module
  (import "shamir_host" "db_execute" (func $execute (param i32 i32) (result i64)))
  (memory (export "memory") 8)
  (data (i32.const 1024) "{data}")
  (data (i32.const 512) "\c0")
  (global $bump (mut i32) (i32.const 131072))
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func $deep (param $n i32) (result i64)
    (if (result i64) (i32.eqz (local.get $n))
      (then (call $execute (i32.const 1024) (i32.const {len})))
      (else (i64.add (call $deep (i32.sub (local.get $n) (i32.const 1))) (i64.const 1)))))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (drop (call $deep (i32.const {GUEST_FRAMES})))
    (i64.or (i64.shl (i64.const 512) (i64.const 32)) (i64.const 1)))
)
"#
    );
    wat::parse_str(&wat).expect("guest WAT")
}

async fn run(shamir: &ShamirDb, batch: &Batch) {
    shamir
        .execute("testdb", &batch.try_build().expect("batch request"))
        .await
        .expect("setup batch");
}

#[tokio::test]
async fn deepest_db_execute_fits_the_call_stack() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let mut batch = Batch::new();
    batch.id(1);
    batch.create_repo(
        "repo",
        ddl::create_repo("main").tables(["parents", "children"]),
    );
    run(&shamir, &batch).await;

    let scope = field_scope(&shamir, "testdb", "main", &["pid", "n"]).await;
    let resolver = scope.resolver.clone();

    let mut batch = Batch::new();
    batch.id(2);
    batch.scopes([scope.scope.clone()]);
    batch.create_index(
        "idx",
        ddl::create_index("parents_pid", "parents")
            .field("pid")
            .build(resolver.as_ref())
            .expect("create_index"),
    );
    run(&shamir, &batch).await;

    let mut batch = Batch::new();
    batch.id(3);
    batch.scopes([scope.scope.clone()]);
    batch.set_table_schema(
        "schema",
        ddl::set_table_schema("children").rules(vec![ddl::field(["pid"])
            .int()
            .required()
            .foreign_key("parents", "pid")
            .build(resolver.as_ref())
            .expect("field rule")]),
    );
    run(&shamir, &batch).await;

    for (table, row) in [
        ("parents", doc().set("pid", 1).expect("field")),
        ("parents", doc().set("pid", 2).expect("field")),
        (
            "children",
            doc()
                .set("pid", 1)
                .expect("field")
                .set("n", 1)
                .expect("field"),
        ),
    ] {
        let mut batch = Batch::new();
        batch.id(4);
        batch.scopes([scope.scope.clone()]);
        batch
            .try_insert("row", insert(table).rows([row]), resolver.as_ref())
            .expect("insert");
        run(&shamir, &batch).await;
    }

    let accept = wat::parse_str(ACCEPT_WAT).expect("validator WAT");
    shamir
        .create_validator_from_wasm("guard", &accept, false)
        .await
        .expect("create validator");
    shamir
        .bind_validator(
            "testdb",
            "main",
            "children",
            "guard",
            vec![WriteOp::Update],
            1000,
        )
        .await
        .expect("bind validator");

    // An even number of negations keeps the predicate; the leaf and its value
    // take the last two levels.
    let mut filter = eq(resolver.as_ref(), "n", 1).expect("filter");
    for _ in 0..MAX_FILTER_DEPTH - 2 {
        filter = not(filter);
    }
    let mut batch = Batch::new();
    batch.id(5);
    batch
        .try_update(
            "update",
            update("children")
                .scoped(resolver.clone())
                .where_(filter)
                .set(
                    doc()
                        .set("pid", 2)
                        .expect("field")
                        .set("n", 2)
                        .expect("field"),
                ),
        )
        .expect("update");
    let request = wire_encode(&batch.try_build().expect("update request")).expect("encode");

    shamir
        .create_function_with_opts(
            "deep",
            FunctionSource::Wasm(&recursing_guest(&request)),
            CreateFunctionOptions::default(),
        )
        .await
        .expect("create function");
    shamir
        .invoke_function_in_db("testdb", "main", "deep", Params::new())
        .await
        .expect("deepest db_execute");

    let mut read = Batch::new();
    read.id(6);
    read.scopes([scope.scope.clone()]);
    read.try_query("rows", Query::from("children").with_scope(resolver.clone()))
        .expect("read");
    let response = shamir
        .execute("testdb", &read.try_build().expect("read request"))
        .await
        .expect("read children");
    let rows = &response.results[&OpSlot(0)].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        crate::row_field_util::row_get_i64(&rows[0], scope.field_id("n")),
        Some(2),
        "the update through the guest must have been applied"
    );
}

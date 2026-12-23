// ============================================================================
// Sub-batch `bind` / `$param` injection tests (P3b).
//
// Outer binds declare child binding slots as `BindingSlot`s; values are
// `FilterValue`s evaluated in the parent scope (FK1 row 7:
// `SubBatchOp.bind: {B: FilterValue}`).
// ============================================================================

use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::batch::BatchOp;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::{BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use shamir_collections::new_map;
use shamir_query_types::filter::{FilterValue, FnCall};
use shamir_query_types::read::{BindingSlot, NavStep, OpSlot};

use super::support::{
    batch_req, entry, entry_after, entry_silent, f_eq, insert_row_op, nav_field, nav_index, param,
    qref, read_where, result, setup, setup_with_scalars, sub_batch_entry, sub_batch_map, RowVal,
};

#[tokio::test]
async fn param_in_insert_values() {
    let resolver = setup().await;
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "users", &["name", "user_id"], &mut users_dict).await;
    let users_name = users_dict.field("name").unwrap();
    let users_user_id = users_dict.field("user_id").unwrap();
    let mut orders_dict = super::support::empty_scope();
    super::support::intern_ids(
        &resolver.db,
        "orders",
        &["user_id", "note"],
        &mut orders_dict,
    )
    .await;
    let orders_user_id = orders_dict.field("user_id").unwrap();
    let orders_note = orders_dict.field("note").unwrap();

    // Seed a user with id field set explicitly.
    let seed = batch_req(
        0,
        false,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[
                    (users_name, RowVal::Str("p3b_alice".to_string())),
                    (users_user_id, RowVal::Int(42)),
                ],
            ))),
        )],
    );
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Inner batch: insert one order using $param 0 as the user_id value.
    let inner = batch_req(
        60,
        false,
        vec![(
            0,
            entry(BatchOp::Insert(insert_row_op(
                "orders",
                &[
                    (orders_user_id, RowVal::Param(0)),
                    (orders_note, RowVal::Str("order1".to_string())),
                ],
            ))),
        )],
    );

    // Outer batch:
    //   user → read user with name p3b_alice (has user_id=42)
    //   sub  → inner batch with bind { 0: $query user[0].user_id }
    //   read_back → read orders where user_id == 42
    let mut bind = new_map();
    bind.insert(
        BindingSlot(0),
        qref(0, vec![nav_index(0), nav_field(users_user_id)]),
    );
    let sub = shamir_query_types::batch::SubBatchOp { batch: inner, bind };

    let outer = batch_req(
        6,
        false,
        vec![
            (
                0,
                entry(BatchOp::Read(read_where(
                    "users",
                    f_eq(users_name, FilterValue::String("p3b_alice".to_string())),
                ))),
            ),
            (1, entry_after(BatchOp::Batch(sub), &[0])),
            (
                2,
                entry_after(
                    BatchOp::Read(read_where(
                        "orders",
                        f_eq(orders_user_id, FilterValue::Int(42)),
                    )),
                    &[1],
                ),
            ),
        ],
    );

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let records = &result(&resp, 2).records;
    assert_eq!(
        records.len(),
        1,
        "read_back must find exactly 1 order with user_id=42; got {:?}",
        records
    );
    assert_eq!(
        super::support::id_row_i64(&records[0], orders_user_id),
        Some(42),
        "inserted order must have user_id == 42 (from $param 0)"
    );
    assert_eq!(
        super::support::id_row_str(&records[0], orders_note).as_deref(),
        Some("order1"),
        "note field must be preserved verbatim"
    );
}

// ============================================================================
// Test 7: param_in_insert_nested
//
// $param resolves at depth inside an object nested in an insert value.
// ============================================================================

#[tokio::test]
async fn param_in_insert_nested() {
    let resolver = setup().await;
    let mut orders_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "orders", &["label", "meta"], &mut orders_dict).await;
    let label = orders_dict.field("label").unwrap();
    let meta = orders_dict.field("meta").unwrap();
    let mut meta_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "orders", &["created_by"], &mut meta_dict).await;
    let created_by = meta_dict.field("created_by").unwrap();

    // Inner batch: insert a row with a nested object containing $param 0.
    let inner = batch_req(
        70,
        false,
        vec![(
            0,
            entry(BatchOp::Insert(insert_row_op(
                "orders",
                &[
                    (meta, RowVal::Doc(vec![(created_by, RowVal::Param(0))])),
                    (label, RowVal::Str("nested_test".to_string())),
                ],
            ))),
        )],
    );

    // Bind binding slot 0 = literal 99, expressed as a FilterValue so the
    // bind resolution path exercises the full FilterValue → value pipeline.
    let mut bind = new_map();
    bind.insert(BindingSlot(0), FilterValue::Int(99));
    let sub = shamir_query_types::batch::SubBatchOp { batch: inner, bind };

    let outer = batch_req(7, false, vec![(0, entry(BatchOp::Batch(sub)))]);

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // The inserted record's nested field must carry the resolved value.
    let inserted = sub_batch_map(result(&resp, 0))
        .get(&OpSlot(0))
        .expect("sub-batch value must carry its insert's result");
    assert_eq!(inserted.records.len(), 1, "must have inserted 1 row");
    drop(resp);

    // Verify via a direct read.
    let read_req = batch_req(
        71,
        false,
        vec![(
            0,
            entry(BatchOp::Read(read_where(
                "orders",
                f_eq(label, FilterValue::String("nested_test".to_string())),
            ))),
        )],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let rows = &result(&read_resp, 0).records;
    assert_eq!(rows.len(), 1, "must find the inserted row by label");
    let created_by_value = super::support::id_row_raw_cell(&rows[0], meta)
        .as_ref()
        .and_then(|meta_doc| super::support::map_field(meta_doc, created_by))
        .and_then(rmpv::Value::as_i64);
    assert_eq!(
        created_by_value,
        Some(99),
        "nested $param must have been substituted to 99"
    );
}

// ============================================================================
// Test 8: param_in_insert_missing_param_errors
//
// An insert value references a `$param` that was NOT bound →
// unbound_param error (not a silent miss like in filters).
// ============================================================================

#[tokio::test]
async fn param_in_insert_missing_param_errors() {
    let resolver = setup().await;
    let mut orders_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "orders", &["user_id"], &mut orders_dict).await;
    let orders_user_id = orders_dict.field("user_id").unwrap();

    // Inner insert references $param 0 that is NOT in bind.
    let inner = batch_req(
        80,
        false,
        vec![(
            0,
            entry(BatchOp::Insert(insert_row_op(
                "orders",
                &[(orders_user_id, RowVal::Param(0))],
            ))),
        )],
    );

    // Bind is EMPTY — the param is not supplied.
    let outer = batch_req(8, false, vec![(0, sub_batch_entry(inner))]);

    let err = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("missing $param in insert value must error");

    assert_eq!(
        err.code(),
        Some("unbound_param"),
        "expected unbound_param, got {:?}",
        err
    );
}

// ============================================================================
// Fix 2 (Finding 8) — user-registered scalar in sub-batch `bind` resolution.
// ============================================================================

/// A sub-batch's `bind` value uses a user-registered scalar (`$fn:
/// my_double(21)`). With the scalar resolver threaded into the bind
/// `FilterContext` (via `.with_scalars(self.resolver.scalar_resolver())` at
/// ~line 350 in `query_runner.rs`), the bind resolves `my_double(21)` to
/// `Int(42)`, injects it as the `$param 0`, and the inner read's WHERE
/// clause (`score == $param 0`) matches the seeded row with `score = 42`.
///
/// **Pre-fix behavior** (builtins-only `ScalarResolver`): `my_double` is an
/// unknown function → `resolve_filter_query` returns `None` for the bind
/// value → the bind resolution fails with `BatchError::QueryError`, and the
/// sub-batch never executes.
#[tokio::test]
async fn sub_batch_bind_user_scalar_resolves_correctly() {
    let resolver = setup_with_scalars().await;
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "users", &["name", "score"], &mut users_dict).await;
    let users_name = users_dict.field("name").unwrap();
    let score = users_dict.field("score").unwrap();

    // Seed a user with score=42.
    let seed = batch_req(
        0,
        false,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[
                    (users_name, RowVal::Str("bind_scalar".to_string())),
                    (score, RowVal::Int(42)),
                ],
            ))),
        )],
    );
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Inner batch: read users where score == $param 0.
    let inner = batch_req(
        30,
        false,
        vec![(
            0,
            entry(BatchOp::Read(read_where("users", f_eq(score, param(0))))),
        )],
    );

    // Outer: sub-batch with bind { 0: $fn my_double(21) }.
    // my_double(21) = 42, so $param 0 = 42 inside the inner batch.
    let mut bind = new_map();
    bind.insert(
        BindingSlot(0),
        FilterValue::FnCall {
            call: FnCall::complex("my_double", vec![FilterValue::Int(21)]),
        },
    );
    let sub = shamir_query_types::batch::SubBatchOp { batch: inner, bind };
    let outer = batch_req(3, false, vec![(0, entry(BatchOp::Batch(sub)))]);

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // The sub-batch's inner read must have found the user with score=42.
    let match_result = sub_batch_map(result(&resp, 0))
        .get(&OpSlot(0))
        .expect("sub-batch value must carry its read's result");
    assert_eq!(
        match_result.records.len(),
        1,
        "inner $param-filtered read should return exactly 1 record (score=42, \
         matched by $param 0 = my_double(21) = 42); got {:?}",
        match_result.records
    );
    assert_eq!(
        super::support::id_row_i64(&match_result.records[0], score),
        Some(42),
        "the returned record should have score=42"
    );
}

#[tokio::test]
async fn unbound_param_in_bind_errors() {
    let resolver = setup().await;
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "users", &["name"], &mut users_dict).await;
    let users_name = users_dict.field("name").unwrap();

    // Inner batch with a trivial read.
    let inner = batch_req(
        51,
        false,
        vec![(
            0,
            entry(BatchOp::Read(read_where(
                "users",
                f_eq(users_name, FilterValue::String("nobody".to_string())),
            ))),
        )],
    );

    // Bind references a $param from the OUTER scope that doesn't exist.
    let mut bind = new_map();
    bind.insert(BindingSlot(0), param(0));
    let sub = shamir_query_types::batch::SubBatchOp { batch: inner, bind };
    let outer = batch_req(5, false, vec![(0, entry(BatchOp::Batch(sub)))]);

    let err = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("$param in bind with no outer scope must error");

    assert_eq!(
        err.code(),
        Some("unbound_param"),
        "expected unbound_param code, got {:?}",
        err
    );
}

// ============================================================================
// A whole referenced row is a document: its keys are named by the dictionary
// of the repository that produced it.
// ============================================================================

#[tokio::test]
async fn bind_takes_a_whole_referenced_row() {
    let resolver = setup().await;
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "users", &["name"], &mut users_dict).await;
    let name = users_dict.field("name").unwrap();

    let seed = batch_req(
        0,
        false,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[(name, RowVal::Str("alice".to_string()))],
            ))),
        )],
    );
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let inner = batch_req(
        60,
        false,
        vec![(0, entry(BatchOp::Read(super::support::read_all("users"))))],
    );
    let mut bind = new_map();
    bind.insert(BindingSlot(0), qref(0, vec![nav_index(0)]));
    let sub = shamir_query_types::batch::SubBatchOp { batch: inner, bind };
    let outer = batch_req(
        8,
        false,
        vec![
            (0, entry(BatchOp::Read(super::support::read_all("users")))),
            (1, entry_after(BatchOp::Batch(sub), &[0])),
        ],
    );

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .expect("a whole row must bind");
    assert_eq!(sub_batch_map(result(&resp, 1))[&OpSlot(0)].records.len(), 1);
}

/// Repositories `main` and `b`, each with its own dictionary.
struct TwoRepos {
    db: DbInstance,
}

#[async_trait::async_trait]
impl TableResolver for TwoRepos {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.db.get_table(&table_ref.repo, &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for TwoRepos {
    async fn resolve_repo(&self, repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo(repo_name)
            .map(|repo| repo.core.clone())
            .ok_or_else(|| DbError::NotFound(format!("repo '{repo_name}' not found")))
    }
}

/// A sub-batch over two repositories: a whole row of the second one is named
/// by the second one's dictionary.
#[tokio::test]
async fn bind_takes_a_row_of_a_sub_batch_spanning_repositories() {
    let repo = |name: &str| RepoConfig {
        name: name.to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users")],
    };
    let db = DbInstance::with_repos(vec![repo("main"), repo("b")])
        .await
        .unwrap();
    let mut dict = super::support::empty_scope();
    let second = db.get_repo("b").unwrap();
    super::support::intern_ids_repo(&second, "users", &["title"], &mut dict).await;
    let title = dict.field("title").unwrap();
    let resolver = TwoRepos { db };

    let read_in = |repo: &str| {
        let mut query = super::support::read_all("users");
        query.from.repo = repo.to_string();
        BatchOp::Read(query)
    };
    let mut insert = insert_row_op("users", &[(title, RowVal::Str("t".to_string()))]);
    insert.insert_into.repo = "b".to_string();
    let mut seed = batch_req(0, false, vec![(0, entry_silent(BatchOp::Insert(insert)))]);
    seed.scopes[0].repo = "b".to_string();
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let reads = shamir_query_types::batch::SubBatchOp {
        batch: batch_req(
            60,
            false,
            vec![(0, entry(read_in("main"))), (1, entry(read_in("b")))],
        ),
        bind: new_map(),
    };
    let mut bind = new_map();
    bind.insert(
        BindingSlot(0),
        qref(0, vec![NavStep::NestedResult(OpSlot(1)), nav_index(0)]),
    );
    let consumer = shamir_query_types::batch::SubBatchOp {
        batch: batch_req(61, false, vec![(0, entry(read_in("main")))]),
        bind,
    };
    let outer = batch_req(
        9,
        false,
        vec![
            (0, entry(BatchOp::Batch(reads))),
            (1, entry_after(BatchOp::Batch(consumer), &[0])),
        ],
    );

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .expect("the row's keys are named by the second repository");
    assert_eq!(sub_batch_map(result(&resp, 1)).len(), 1);
}

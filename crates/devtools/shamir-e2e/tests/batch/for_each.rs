//! End-to-end proof of OQL Epic 04 `for_each` data-dependent loop
//! (Phases A-D) over a REAL wire round-trip: real `ServerLauncher` (TCP),
//! real `shamir_client::Client`, real SCRAM handshake — not an in-process
//! planner call.
//!
//! Mirrors the boot/connect pattern of `batch_when_e2e.rs` (Epic03/E), but
//! for `Batch::for_each`.
//!
//! Task #656 — OQL Epic 04 / Phase E.
//!
//! Unlike Epic03's `when` (which hit a real blocking bug — field-based
//! comparisons always fold to a fixed result, #651, still open — forcing
//! that e2e file to use synthetic `IsNull`/`IsNotNull` guards instead of
//! real data-driven conditions), `ForEach`'s `over` has NO such limitation:
//! `over` can be a genuine `$query` column reference, resolved once
//! against real data, with no scratch-interner involved (see
//! `docs/dev-artifacts/design/oql-04-loops-foreach-adr.md`'s "Bug #651 —
//! independence of `bind_row`" section). So this file exercises the REAL,
//! INTENDED, canonical scenario directly — no workaround needed.

use std::path::PathBuf;
use std::rc::Rc;

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_client::builder::val::{func, lit, param, NavStepInput};
use shamir_client::builder::write::insert;
use shamir_client::builder::Query;
use shamir_client::{BatchRequest, Client, ConnectOptions};
use shamir_query_builder::doc;
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerLauncher};

fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn make_config(temp: &TempDir) -> Config {
    let data_dir: PathBuf = temp.path().to_path_buf();
    Config {
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        kdf_defaults: fast_kdf(),
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: "127.0.0.1:0".into(),
            profile: Some(ProfileKind::TlsExporter),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup: None,
    }
}

/// Boots a real server + connects a real client. Returns both so the caller
/// can run batches and then shut down.
async fn boot() -> (
    shamir_server::server::ServerHandle,
    Client,
    Zeroizing<Vec<u8>>,
) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    // Leak the tempdir so it outlives this fn — the server keeps using the
    // data_dir for the lifetime of the test.
    let temp = Box::leak(Box::new(temp));
    let password = b"correct horse battery staple".to_vec();

    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config: make_config(temp),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password.clone()),
        },
    };
    let handle = launcher.launch().await.expect("launcher boot");
    let addr = handle.first_tls_exporter_addr().expect("bound");

    let client = Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".into(),
        username: "admin".into(),
        password: Zeroizing::new(password.clone()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("connect");

    (handle, client, Zeroizing::new(password))
}

/// Mints the repo's REAL `(name, id)` field dictionary through the client's
/// `touch_fields` interner op, plus the §B.6 scope entry every field-bearing
/// batch must stamp.
///
/// The op-60 bootstrap dump delivers the server-issued 16-byte dictionary
/// incarnation (field-id-wire §B.2); the op-61 touch is fenced on it and
/// the scope table carries the REAL Inc (the empty placeholder is gone).
async fn repo_scope(
    client: &Client,
    db: &str,
    repo: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, ScopeTable) {
    client
        .dump_repo(db, repo)
        .await
        .expect("interner bootstrap dump must succeed");
    let incarnation = client
        .repo_dictionary(db, repo)
        .map(|(inc, _)| inc.to_vec())
        .expect("dump must deliver the dictionary incarnation");
    let mappings = client
        .touch_fields(db, repo, fields)
        .await
        .expect("interner touch");
    let mut dict = LocalFieldDictionary::new();
    for (name, id) in mappings {
        let fid = FieldId::new(id).expect("interner issued a zero field id");
        dict.touch(&name, fid).expect("dictionary touch");
    }
    (
        Rc::new(dict),
        ScopeTable {
            repo: repo.to_string(),
            incarnation,
        },
    )
}

/// Creates db `db` with repo `main` / tables `orders` (seed with order rows)
/// and `audit_log` (empty), ready for DML.
async fn make_db(client: &Client, db: &str) {
    let mut mk_db = Batch::new();
    mk_db.id(1);
    mk_db.create_db("mk", ddl::create_db(db));
    client
        .execute("default", mk_db.build())
        .await
        .expect("create db");

    let mut mk_table = Batch::new();
    mk_table.id(2);
    mk_table.create_repo("mr", ddl::create_repo("main"));
    mk_table.create_table("tb-orders", ddl::create_table("orders").repo("main"));
    mk_table.create_table("tb-audit", ddl::create_table("audit_log").repo("main"));
    client
        .execute(db, mk_table.build())
        .await
        .expect("create repo+tables");
}

/// Builds the inner loop body: insert one row into `audit_log`, with
/// `order_id` bound to the current loop element (`param(0)` — binding slot 0
/// is `for_each`'s `bind_row`) and a fixed `note`.
fn audit_insert_body(dict: &dyn FieldResolver) -> BatchRequest {
    let mut inner = Batch::new();
    inner
        .try_insert(
            "audit",
            insert("audit_log").rows([doc! {
                "order_id" => param(0),
                "note" => "audited",
            }]),
            dict,
        )
        .expect("audit insert registers");
    inner.build()
}

/// Like [`audit_insert_body`], but with an EXTRA `guard` field computed via
/// `$fn: math/mod(1, param(0))` (`crates/query/shamir-funclib/src/math.rs`'s
/// `"mod"` entry, dispatch name `"math/mod"`). `math/mod` errors with
/// `div_by_zero` when its divisor argument is zero — a genuine, PURE,
/// data-dependent function of the current iteration's own bind_row value,
/// with no dependency on any other iteration's state.
///
/// Used instead of a unique-index violation for the mid-loop-failure e2e
/// scenario below (`for_each_iteration_error_mid_loop_rolls_back_whole_tx_over_real_wire`)
/// because of two issues — one now-fixed, one still-open (and out of scope
/// here) — that make a unique-index-based cross-iteration conflict unreliable
/// inside a single still-open transaction:
///   1. FIXED as of #983 (commit `80d08caa`): `FilterValue`'s
///      `#[serde(untagged)]` msgpack round-trip USED TO collapse a literal
///      array whose every element is a small int (0-127) into the WRONG
///      variant (`FilterValue::Binary` via `serde_bytes`, ambiguous with
///      msgpack's positive-fixint encoding) instead of `FilterValue::Array` —
///      so a small-valued `over` literal like `[1, 1, 2]` failed to resolve as
///      a list at all, over the real wire. The strict `de_binary_strict`
///      deserializer in `crates/query/shamir-query-types/src/filter/filter_value.rs`
///      (which rejects `visit_seq`/`visit_str` callbacks, accepting only
///      genuine byte-buffer wire shapes) now closes that ambiguity, so this is
///      no longer a live blocker.
///   2. FIXED by #1039: unique-index validation now includes an intra-tx
///      dedup check in Phase 2.6 (`crates/engine/shamir-engine/src/tx/pre_commit.rs`)
///      using an O(1)-amortized TFxMap keyed by (table_token, index_key). Two
///      inserts claiming the same unique key within the SAME transaction now
///      correctly abort with UniqueViolation instead of silently committing.
///      (`#987` moved `rederive_base_index_ops_post_stage` to run before Phase
///      2.6's loop so a tx staged BEFORE a mid-tx `CREATE UNIQUE INDEX` gets
///      retroactively validated — a timing/ordering fix, which remains relevant;
///      #1039 closed the staged-vs-staged-in-the-same-tx gap.)
///
/// Issue (1) is fixed as of #983 (commit `80d08caa`); issue (2) is now fixed
/// by #1039, so a unique-index-based conflict would be reliable within a single
/// open transaction. This `math/mod` workaround is retained for historical
/// compatibility — the div-by-zero technique is self-contained to the failing
/// iteration's own insert (no cross-iteration durable-state check involved).
fn audit_insert_body_with_div_guard(dict: &dyn FieldResolver) -> BatchRequest {
    let mut inner = Batch::new();
    inner
        .try_insert(
            "audit",
            insert("audit_log").rows([doc! {
                "order_id" => param(0),
                "note" => "audited",
                "guard" => func("math/mod", [lit(1_i64), param(0)]),
            }]),
            dict,
        )
        .expect("guarded audit insert registers");
    inner.build()
}

/// Unwraps the loop op's `QueryResultValue` into its ordered iteration list
/// and returns the iteration count.
fn loop_iteration_count(loop_result: &shamir_query_types::read::QueryResult) -> usize {
    let value = loop_result
        .value
        .as_ref()
        .expect("loop must carry a value")
        .clone();
    let QueryResultValue::Loop(iterations) = value
        .resolve(QueryResultValueKind::Loop)
        .expect("loop value must resolve as Loop")
    else {
        panic!("loop value must be a Loop iteration list");
    };
    iterations.len()
}

/// Scenario 1 (canonical): read all order ids for a customer via a real
/// `$query` column ref, then for_each-insert one `audit_log` row per order,
/// each row referencing that order's REAL id — proving real cross-query
/// data flows through `over` and the loop bind slot over the wire.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn for_each_over_query_column_ref_inserts_one_audit_row_per_order_over_real_wire() {
    let (handle, client, _password) = boot().await;
    let db = "fedb_basic";
    make_db(&client, db).await;
    let (dict, scope) = repo_scope(
        &client,
        db,
        "main",
        &["order_id", "customer_id", "amount", "note"],
    )
    .await;

    // Seed 3 orders for "alice" (with explicit, distinct `order_id`
    // values — the field the loop's `over` column-ref reads), 1 for "bob"
    // (to prove the where_eq filter narrows `over` to only alice's
    // orders).
    let expected_ids: Vec<i64> = vec![1001, 1002, 1003];
    let mut seed = Batch::new();
    seed.id(3);
    seed.scopes([scope.clone()]);
    seed.try_insert(
        "o1",
        insert("orders").rows([doc! {
            "order_id" => expected_ids[0],
            "customer_id" => "alice",
            "amount" => 10_i64,
        }]),
        dict.as_ref(),
    )
    .expect("seed o1");
    seed.try_insert(
        "o2",
        insert("orders").rows([doc! {
            "order_id" => expected_ids[1],
            "customer_id" => "alice",
            "amount" => 20_i64,
        }]),
        dict.as_ref(),
    )
    .expect("seed o2");
    seed.try_insert(
        "o3",
        insert("orders").rows([doc! {
            "order_id" => expected_ids[2],
            "customer_id" => "alice",
            "amount" => 30_i64,
        }]),
        dict.as_ref(),
    )
    .expect("seed o3");
    seed.try_insert(
        "o4",
        insert("orders").rows([doc! {
            "order_id" => 2001_i64,
            "customer_id" => "bob",
            "amount" => 99_i64,
        }]),
        dict.as_ref(),
    )
    .expect("seed o4");
    client
        .execute_with_touch(db, seed.build())
        .await
        .expect("seed");

    // Transactional batch: read alice's orders -> for_each-insert one
    // audit_log row per order id.
    let mut b = Batch::new();
    b.id(4);
    b.scopes([scope.clone()]);
    b.transactional();
    let orders_q = b
        .try_query(
            "orders_q",
            Query::from("orders")
                .with_scope(dict.clone())
                .where_eq("customer_id", "alice"),
        )
        .expect("orders query registers");
    let over_ref = orders_q
        .column(dict.as_ref(), [NavStepInput::Key("order_id".to_string())])
        .expect("over column resolves");
    let inner = audit_insert_body(dict.as_ref());
    let loop_op = b.for_each("loop", over_ref, 0, inner);

    let resp = client
        .execute_with_touch(db, b.build())
        .await
        .expect("txn-basic");

    let loop_result = resp
        .results
        .get(&OpSlot(loop_op.slot()))
        .expect("loop slot");
    assert!(!loop_result.skipped, "loop must run: {loop_result:?}");
    let list_len = loop_iteration_count(loop_result);
    assert_eq!(
        list_len, 3,
        "loop result must have exactly 3 elements, one per seeded order: {loop_result:?}"
    );

    // Cross-check: audit_log must have exactly 3 rows, one per real order id.
    let mut q = Batch::new();
    q.id(5);
    q.scopes([scope.clone()]);
    q.try_query("audit_rows", Query::from("audit_log"))
        .expect("audit read registers");
    let vresp = client
        .execute_with_touch(db, q.build())
        .await
        .expect("verify read");
    let rows = &vresp
        .results
        .get(&OpSlot(0))
        .expect("audit_rows slot")
        .records;
    assert_eq!(
        rows.len(),
        3,
        "exactly one audit row per seeded order must exist: {rows:?}"
    );
    let mut actual_ids: Vec<i64> = rows
        .iter()
        .map(|r| {
            r.get_value_i64("order_id")
                .expect("audit row must have order_id")
        })
        .collect();
    actual_ids.sort_unstable();
    assert_eq!(
        actual_ids, expected_ids,
        "each audit row's order_id must match a REAL seeded order id \
         (proves `over` resolved real cross-query data end-to-end over the wire)"
    );
    for row in rows.iter() {
        assert_eq!(
            row.get_value_str("note"),
            Some("audited"),
            "every audit row must carry the loop body's fixed note field: {rows:?}"
        );
    }

    client.close().await;
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rv_client_2d08f353_smart_for_each_over_query_ref() {
    let (handle, client, _password) = boot().await;
    let db = "fedb_smart_query_ref";
    make_db(&client, db).await;
    let (dict, scope) = repo_scope(
        &client,
        db,
        "main",
        &["order_id", "customer_id", "amount", "note"],
    )
    .await;
    let expected_ids = [1001_i64, 1002, 1003];
    let mut seed = Batch::new();
    seed.id(1);
    seed.scopes([scope.clone()]);
    for (index, order_id) in expected_ids.into_iter().enumerate() {
        seed.try_insert(
            format!("o{index}"),
            insert("orders").rows([doc! {
                "order_id" => order_id,
                "customer_id" => "alice",
                "amount" => (index as i64 + 1) * 10,
            }]),
            dict.as_ref(),
        )
        .expect("seed order");
    }
    client
        .execute_with_touch(db, seed.build())
        .await
        .expect("seed");
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.clone()]);
    b.transactional();
    let orders_q = b
        .try_query(
            "orders_q",
            Query::from("orders")
                .with_scope(dict.clone())
                .where_eq("customer_id", "alice"),
        )
        .expect("orders query registers");
    let over_ref = orders_q
        .column(dict.as_ref(), [NavStepInput::Key("order_id".to_string())])
        .expect("over column resolves");
    let loop_op = b.for_each("loop", over_ref, 0, audit_insert_body(dict.as_ref()));
    let resp = client
        .execute_with_touch(db, b.build())
        .await
        .expect("txn-basic");
    let loop_result = resp
        .results
        .get(&OpSlot(loop_op.slot()))
        .expect("loop slot");
    assert!(!loop_result.skipped, "loop must run: {loop_result:?}");
    let list_len = loop_iteration_count(loop_result);
    assert_eq!(
        list_len, 3,
        "loop result must have exactly 3 elements, one per seeded order: {loop_result:?}"
    );
    let mut q = Batch::new();
    q.id(3);
    q.scopes([scope.clone()]);
    q.try_query("audit_rows", Query::from("audit_log"))
        .expect("audit read registers");
    let vresp = client
        .execute_with_touch(db, q.build())
        .await
        .expect("verify read");
    let rows = &vresp
        .results
        .get(&OpSlot(0))
        .expect("audit_rows slot")
        .records;
    assert_eq!(
        rows.len(),
        3,
        "exactly one audit row per seeded order must exist: {rows:?}"
    );
    let mut actual_ids: Vec<i64> = rows
        .iter()
        .map(|row| {
            row.get_value_i64("order_id")
                .expect("audit row must have order_id")
        })
        .collect();
    actual_ids.sort_unstable();
    assert_eq!(actual_ids, expected_ids);
    for row in rows.iter() {
        assert_eq!(
            row.get_value_str("note"),
            Some("audited"),
            "every audit row must carry the loop body's fixed note field: {rows:?}"
        );
    }
    client.close().await;
    handle.shutdown().await;
}

/// Scenario 2: zero iterations — seed zero matching orders, assert the loop
/// result is an empty list and NO audit rows are inserted, over the real
/// wire.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn for_each_zero_matching_orders_produces_empty_list_and_no_audit_rows_over_real_wire() {
    let (handle, client, _password) = boot().await;
    let db = "fedb_zero";
    make_db(&client, db).await;
    let (dict, scope) = repo_scope(
        &client,
        db,
        "main",
        &["id", "order_id", "customer_id", "amount", "note"],
    )
    .await;

    // Seed an order for a DIFFERENT customer — "carol"'s query below will
    // match zero rows.
    let mut seed = Batch::new();
    seed.id(1);
    seed.scopes([scope.clone()]);
    seed.try_insert(
        "o1",
        insert("orders").rows([doc! {
            "customer_id" => "dave",
            "amount" => 5_i64,
        }]),
        dict.as_ref(),
    )
    .expect("seed o1");
    client
        .execute_with_touch(db, seed.build())
        .await
        .expect("seed");

    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.clone()]);
    b.transactional();
    let orders_q = b
        .try_query(
            "orders_q",
            Query::from("orders")
                .with_scope(dict.clone())
                .where_eq("customer_id", "carol"),
        )
        .expect("orders query registers");
    let over_ref = orders_q
        .column(dict.as_ref(), [NavStepInput::Key("id".to_string())])
        .expect("over column resolves");
    let inner = audit_insert_body(dict.as_ref());
    let loop_op = b.for_each("loop", over_ref, 0, inner);

    let resp = client
        .execute_with_touch(db, b.build())
        .await
        .expect("txn-zero");

    let loop_result = resp
        .results
        .get(&OpSlot(loop_op.slot()))
        .expect("loop slot");
    assert!(!loop_result.skipped, "loop must run: {loop_result:?}");
    let list_len = loop_iteration_count(loop_result);
    assert_eq!(
        list_len, 0,
        "zero matching orders must produce zero iterations: {loop_result:?}"
    );

    let mut q = Batch::new();
    q.id(3);
    q.scopes([scope.clone()]);
    q.try_query("audit_rows", Query::from("audit_log"))
        .expect("audit read registers");
    let vresp = client
        .execute_with_touch(db, q.build())
        .await
        .expect("verify read");
    let rows = &vresp
        .results
        .get(&OpSlot(0))
        .expect("audit_rows slot")
        .records;
    assert_eq!(
        rows.len(),
        0,
        "no audit rows must exist when zero orders matched: {rows:?}"
    );

    client.close().await;
    handle.shutdown().await;
}

/// Scenario 3: literal-array `over` — a `for_each` whose `over` is a small
/// literal array of ids (not a `$query` ref), proving that source works
/// over the real wire too (not just in-process).
///
/// Also the #660 regression proof: the batch is transactional and its ONLY
/// top-level entry is a bare `ForEach` (no other `Read`/`Insert` alongside).
/// Before the fix `distinct_repos()` didn't walk into `Batch`/`ForEach`
/// bodies, so this shape failed with `"transactional batch has no data ops
/// to target a repo"` and this test carried a workaround (an extra
/// `orders_probe` top-level `Read` solely to supply a `table_ref()`). #660
/// is fixed — `distinct_repos()` now recurses into nested bodies — and the
/// workaround is removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn for_each_over_literal_array_inserts_one_audit_row_per_literal_over_real_wire() {
    let (handle, client, _password) = boot().await;
    let db = "fedb_literal";
    make_db(&client, db).await;
    let (dict, scope) = repo_scope(
        &client,
        db,
        "main",
        &["order_id", "customer_id", "amount", "note"],
    )
    .await;

    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.clone()]);
    b.transactional();
    let over_literal = vec![lit(101_i64), lit(202_i64), lit(303_i64)];
    let inner = audit_insert_body(dict.as_ref());
    let loop_op = b.for_each("loop", over_literal, 0, inner);

    let resp = client
        .execute_with_touch(db, b.build())
        .await
        .expect("txn-literal");

    let loop_result = resp
        .results
        .get(&OpSlot(loop_op.slot()))
        .expect("loop slot");
    assert!(!loop_result.skipped, "loop must run: {loop_result:?}");
    let list_len = loop_iteration_count(loop_result);
    assert_eq!(
        list_len, 3,
        "literal-array over with 3 elements must produce 3 iterations: {loop_result:?}"
    );

    let mut q = Batch::new();
    q.id(2);
    q.scopes([scope.clone()]);
    q.try_query("audit_rows", Query::from("audit_log"))
        .expect("audit read registers");
    let vresp = client
        .execute_with_touch(db, q.build())
        .await
        .expect("verify read");
    let rows = &vresp
        .results
        .get(&OpSlot(0))
        .expect("audit_rows slot")
        .records;
    assert_eq!(rows.len(), 3, "exactly 3 audit rows must exist: {rows:?}");
    let mut actual_ids: Vec<i64> = rows
        .iter()
        .map(|r| {
            r.get_value_i64("order_id")
                .expect("audit row must have order_id")
        })
        .collect();
    actual_ids.sort_unstable();
    assert_eq!(
        actual_ids,
        vec![101, 202, 303],
        "each audit row's order_id must match a literal from `over`: {rows:?}"
    );

    client.close().await;
    handle.shutdown().await;
}

/// Scenario 4: error mid-loop in a transactional batch — a genuine
/// DATA-DEPENDENT failure on the second iteration (iteration 0 provably
/// succeeds and writes a real row first) must roll back the whole
/// transactional batch, including a "good" insert that ran before the loop
/// — no partial audit rows survive.
///
/// Uses `audit_insert_body_with_div_guard`'s `math/mod` div-by-zero
/// technique rather than a unique-index violation — see that function's
/// doc comment for why a unique-index-based approach is unreliable here
/// (two separate, pre-existing, out-of-scope issues: (1) a `FilterValue`
/// msgpack-untagged-enum ambiguity that misdecodes a literal array of
/// small ints as `Binary` instead of `Array`, discovered while adjusting
/// this very test — the ORIGINAL `over: [1, 1, 2]` literal tripped exactly
/// this, so `over` never even resolved to a list, meaning this test
/// previously aborted for a completely unrelated reason and never actually
/// reached iteration 0's insert at all; and (2) unique-index validation
/// only checks against DURABLE state, so two inserts claiming the same key
/// within ONE still-open transaction don't conflict with each other and
/// the tx would silently commit with a duplicate instead of aborting).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn for_each_iteration_error_mid_loop_rolls_back_whole_tx_over_real_wire() {
    let (handle, client, _password) = boot().await;
    let db = "fedb_txabort";
    make_db(&client, db).await;
    let (dict, scope) = repo_scope(
        &client,
        db,
        "main",
        &["order_id", "customer_id", "amount", "note", "guard"],
    )
    .await;

    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.clone()]);
    b.transactional();
    // A "good" write that must be rolled back too when the loop fails.
    b.try_insert(
        "good",
        insert("orders").rows([doc! {
            "customer_id" => "erin",
            "amount" => 1_i64,
        }]),
        dict.as_ref(),
    )
    .expect("good insert registers");
    // over: [301, 0, 303] -- iteration 0 inserts order_id=301 (ok: a real
    // row is written, math/mod(1, 301) succeeds), iteration 1 has
    // order_id=0, so its `guard` field's math/mod(1, 0) div-by-zero fails
    // the whole op, iteration 2 (order_id=303) must never run. 301/303 are
    // both >=128 so they avoid the msgpack fixint/Binary ambiguity
    // described above (values 0-127 in EVERY element of the array would
    // trigger it; 0 alone, mixed with >=128 values, is safe since the
    // ambiguity requires the WHOLE array to be byte-shaped).
    let over_literal = vec![lit(301_i64), lit(0_i64), lit(303_i64)];
    let inner = audit_insert_body_with_div_guard(dict.as_ref());
    b.for_each("loop", over_literal, 0, inner);

    let resp = client.execute_with_touch(db, b.build()).await;
    // Depending on how the client surfaces a mid-batch failure inside a
    // transactional batch, either `execute` itself errors, or it succeeds
    // with a TransactionInfo reporting `Aborted`. Handle both shapes.
    if let Ok(resp) = resp {
        let tx_info = resp
            .transaction
            .as_ref()
            .expect("transactional batch must carry TransactionInfo");
        assert_eq!(
            tx_info.status,
            TransactionStatus::Aborted,
            "a for_each iteration failure must abort the whole tx batch: {tx_info:?}"
        );
    }

    // Neither the "good" order insert nor any audit_log row must survive.
    let mut q = Batch::new();
    q.id(2);
    q.scopes([scope.clone()]);
    q.try_query("orders_rows", Query::from("orders"))
        .expect("orders read registers");
    q.try_query("audit_rows", Query::from("audit_log"))
        .expect("audit read registers");
    let vresp = client
        .execute_with_touch(db, q.build())
        .await
        .expect("verify read");
    let order_rows = &vresp
        .results
        .get(&OpSlot(0))
        .expect("orders_rows slot")
        .records;
    let audit_rows = &vresp
        .results
        .get(&OpSlot(1))
        .expect("audit_rows slot")
        .records;
    assert_eq!(
        order_rows.len(),
        0,
        "the 'good' order insert must have been rolled back too: {order_rows:?}"
    );
    assert_eq!(
        audit_rows.len(),
        0,
        "no partial audit rows must survive a mid-loop tx abort: {audit_rows:?}"
    );

    client.close().await;
    handle.shutdown().await;
}

//! Admin DDL gating (superuser vs non-superuser), server-side query-limits
//! cap and query-language version dispatch.

use std::sync::Arc;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::doc;
use shamir_query_builder::write::upsert;
use shamir_query_builder::Query;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_server::db_handler::{DbResponse, QueryLimitsCap, ShamirDbHandler};

use super::common::{
    decode, encode, execute_built, execute_built_with_version, make_db_with_table, repo_scope,
    root_session, user_session,
};

// --------------------------------------------------------------------------
// Admin DDL through the wire — superuser allowed.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_batch_allowed_for_superuser() {
    // Start with the DB present but no `inventory` table yet; create it via
    // a wire-side admin batch.
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    shamir.create_db("prod").await.expect("create_db");
    let cfg = RepoConfig::new("main", BoxRepoFactory::in_memory());
    shamir.add_repo("prod", cfg).await.expect("add repo");
    let handler = ShamirDbHandler::new(Arc::new(shamir));
    let session = root_session();

    let mut b = Batch::new();
    b.id(1);
    b.create_table("mk", ddl::create_table("inventory").repo("main"));
    let admin = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&admin),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let resp = match res {
        DbResponse::Batch { response } => response,
        other => panic!("expected Batch from create_table, got {:?}", other),
    };
    assert!(resp.results.contains_key(&OpSlot(0)), "mk result present");

    // Verify table is usable: insert + read back.
    let shamir_db = handler.db();
    let (resolver, scope) = repo_scope(shamir_db, "prod", "main", &["sku", "stock"]).await;
    let sku_id = resolver.field("sku").expect("sku resolves");
    let stock_id = resolver.field("stock").expect("stock resolves");
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope]);
    b.try_upsert(
        "ins",
        upsert("inventory")
            .scoped(resolver.clone())
            .key(doc! { "sku" => "X1" })
            .value(doc! { "sku" => "X1", "stock" => 42 }),
    )
    .unwrap();
    b.try_query("rd", Query::from("inventory").with_scope(resolver))
        .expect("query registers");
    let rw = execute_built("prod", b.build());
    let res2 = decode(
        &handler
            .handle(&session, &encode(&rw), &ConnectionServices::without_push(0))
            .await
            .unwrap(),
    );
    let resp2 = match res2 {
        DbResponse::Batch { response } => response,
        other => panic!("expected Batch on read, got {:?}", other),
    };
    let rows = &resp2.results.get(&OpSlot(1)).expect("rd result").records;
    assert_eq!(rows.len(), 1);
    let QueryRecord::Full(DVal::Map(row), _) = &rows[0] else {
        panic!("expected numeric full row, got {:?}", rows[0]);
    };
    assert_eq!(row.get(&sku_id), Some(&DVal::String("X1".to_string())));
    assert_eq!(row.get(&stock_id), Some(&DVal::Int(42)));
}

// --------------------------------------------------------------------------
// Admin DDL through the wire — non-superuser denied with typed error.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_batch_denied_for_non_superuser() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    let handler = ShamirDbHandler::new(shamir);
    let session = user_session(); // not superuser

    let mut b = Batch::new();
    b.id(6);
    b.drop_table(
        "drop",
        // Unsigned on purpose: the builder requires a tag, so strip it.
        match ddl::drop_table("items")
            .repo("main")
            .hmac("unused")
            .build()
            .expect("build drop table")
        {
            shamir_query_types::batch::BatchOp::DropTable(mut op) => {
                op.hmac = None;
                shamir_query_types::batch::BatchOp::DropTable(op)
            }
            other => other,
        },
    );
    let admin = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&admin),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match res {
        DbResponse::Error { fault } => {
            let (code, _message) = shamir_server::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "permission_denied");
        }
        other => panic!("expected permission_denied, got {:?}", other),
    }
}

// --------------------------------------------------------------------------
// Server-side query-limits cap — operator's max wins over client payload.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_query_limits_cap_clamps_max_queries() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    // Hard cap at 2 queries per batch — way below the client default of 50.
    let handler = ShamirDbHandler::new(shamir).with_query_limits(QueryLimitsCap {
        max_result_size_bytes: usize::MAX,
        max_execution_time_secs: u64::MAX,
        max_queries_per_batch: 2,
        ..QueryLimitsCap::UNLIMITED
    });
    let session = user_session();

    // Client sends 5 queries with the default `BatchLimits` (max_queries=50).
    // Server-side cap clamps to 2 → planner returns TooManyQueries with
    // max=2, not max=50.
    let mut b = Batch::new();
    b.id(3);
    b.scopes([repo_scope(handler.db(), "prod", "main", &[]).await.1]);
    for alias in ["q1", "q2", "q3", "q4", "q5"] {
        b.try_query(alias, Query::from("items"))
            .expect("query registers");
    }
    let req = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match res {
        DbResponse::Error { fault } => {
            assert_eq!(
                fault.code,
                shamir_query_types::wire::WireFaultCode::Validation,
                "TooManyQueries folds onto the Validation fault"
            );
        }
        other => panic!("expected limits error, got {:?}", other),
    }
}

// --------------------------------------------------------------------------
// Query-language version dispatch — unsupported version → typed error.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_query_version_rejected_before_db_work() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    let handler = ShamirDbHandler::new(shamir);
    let session = user_session();

    // 99 is not in `SUPPORTED_QUERY_LANG_VERSIONS`. Expect a typed error
    // BEFORE the batch hits the DB layer.
    let mut b = Batch::new();
    b.id(4);
    b.try_query("all", Query::from("items"))
        .expect("query registers");
    let req = execute_built_with_version("prod", 99, b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match res {
        DbResponse::Error { fault } => {
            let (code, _message) = shamir_server::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "unsupported_query_version");
            // The refusal names the supported range structurally: member 8
            // carries the lowest and member 9 the highest supported version
            // (see `db_error_response` in wire_faults.rs). Today the list is
            // `[5]`, so both bounds are the current version.
            let supported = shamir_server::version::SUPPORTED_QUERY_LANG_VERSIONS;
            let lo = u64::from(*supported.iter().min().expect("supported is non-empty"));
            let hi = u64::from(*supported.iter().max().expect("supported is non-empty"));
            assert_eq!(fault.grammar_member, Some(lo), "member 8 = min supported");
            assert_eq!(fault.numeric_limit, Some(hi), "member 9 = max supported");
        }
        other => panic!("expected unsupported_query_version, got {:?}", other),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn current_query_version_accepted() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    let handler = ShamirDbHandler::new(shamir);
    let session = user_session();

    let mut b = Batch::new();
    b.id(5);
    b.scopes([repo_scope(handler.db(), "prod", "main", &[]).await.1]);
    b.try_query("all", Query::from("items"))
        .expect("query registers");
    let req = execute_built_with_version(
        "prod",
        shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        b.build(),
    );
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    assert!(
        matches!(res, DbResponse::Batch { .. }),
        "current version must be accepted; got {:?}",
        res
    );
}

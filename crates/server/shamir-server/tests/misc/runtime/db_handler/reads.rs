//! Multi-record reads with filter/order/limit and multi-query batches
//! chained through `$query` references.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::doc;
use shamir_query_builder::write::upsert;
use shamir_query_builder::Query;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_server::db_handler::{DbResponse, ShamirDbHandler};

use super::common::{decode, encode, execute_built, make_db_with_table, repo_scope, user_session};

// --------------------------------------------------------------------------
// Multi-record read with WHERE + ORDER BY + LIMIT — confirm nothing is
// truncated and stats/pagination flow back to the client.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_with_filter_order_limit_returns_full_payload() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    let handler = ShamirDbHandler::new(shamir.clone());
    let session = user_session();

    // Seed 5 records via Set ops in a single batch.
    let (resolver, scope) = repo_scope(&shamir, "prod", "main", &["id", "qty"]).await;
    let qty_id = resolver.field("qty").expect("qty resolves");
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.clone()]);
    b.return_only(std::iter::empty::<String>());
    for (alias, key, qty) in [
        ("s1", "a", 3),
        ("s2", "b", 1),
        ("s3", "c", 4),
        ("s4", "d", 1),
        ("s5", "e", 5),
    ] {
        b.try_upsert(
            alias,
            upsert("items")
                .scoped(resolver.clone())
                .key(doc! { "id" => key })
                .value(doc! { "id" => key, "qty" => qty }),
        )
        .unwrap();
    }
    let seed = execute_built("prod", b.build());
    let _ = handler
        .handle(
            &session,
            &encode(&seed),
            &ConnectionServices::without_push(0),
        )
        .await
        .unwrap();

    // Query: qty >= 3, ordered by qty DESC, limit 2.
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.clone()]);
    let q = Query::from("items")
        .with_scope(resolver.clone())
        .where_gte("qty", 3)
        .order_by_desc("qty")
        .limit(2)
        .offset(0);
    let h = b.try_query("top", q).expect("query registers");
    let read = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&read),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let resp = match res {
        DbResponse::Batch { response } => response,
        other => panic!("expected Batch, got {:?}", other),
    };

    let qr = resp
        .results
        .get(&OpSlot(h.slot()))
        .expect("top result present");
    assert_eq!(qr.records.len(), 2, "limit=2 should yield exactly 2 rows");

    // ORDER BY qty DESC over {3,4,5} → top two are 5 then 4.
    let qty_of = |record: &QueryRecord| match record {
        QueryRecord::Full(DVal::Map(row), _) => match row.get(&qty_id) {
            Some(DVal::Int(value)) => *value,
            other => panic!("qty value is {other:?}"),
        },
        other => panic!("expected numeric full row, got {other:?}"),
    };
    assert_eq!(qty_of(&qr.records[0]), 5);
    assert_eq!(qty_of(&qr.records[1]), 4);

    // Stats and pagination metadata flow through.
    assert!(qr.stats.is_some(), "stats should be returned");
    assert!(
        qr.pagination.is_some(),
        "pagination metadata should be returned"
    );

    // Execution plan + timing in the envelope.
    assert!(!resp.execution_plan.is_empty(), "execution_plan present");
    // execution_time_us is a u64; just touch the field to assert presence.
    let _ = resp.execution_time_us;
}

// --------------------------------------------------------------------------
// Multi-query batch with $query reference — independent reads run in
// parallel, dependent reads chain through the planner.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multi_query_batch_with_query_reference() {
    let shamir = make_db_with_table("prod", "main", "users").await;
    {
        // Add a second table to the same repo via direct API (admin batch
        // ops are exercised separately in `admin_batch_allowed_for_superuser`).
        let db = shamir.get_db("prod").expect("prod db");
        db.create_table("main", "orders").await.expect("add orders");
    }
    let handler = ShamirDbHandler::new(shamir.clone());
    let session = user_session();

    // Seed users + orders.
    let (resolver, scope) =
        repo_scope(&shamir, "prod", "main", &["id", "name", "user_id", "amt"]).await;
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.clone()]);
    b.return_only(std::iter::empty::<String>());
    b.try_upsert(
        "u1",
        upsert("users")
            .scoped(resolver.clone())
            .key(doc! { "id" => 1 })
            .value(doc! { "id" => 1, "name" => "alice" }),
    )
    .unwrap();
    b.try_upsert(
        "u2",
        upsert("users")
            .scoped(resolver.clone())
            .key(doc! { "id" => 2 })
            .value(doc! { "id" => 2, "name" => "bob" }),
    )
    .unwrap();
    b.try_upsert(
        "o1",
        upsert("orders")
            .scoped(resolver.clone())
            .key(doc! { "id" => 100 })
            .value(doc! { "id" => 100, "user_id" => 1, "amt" => 9 }),
    )
    .unwrap();
    b.try_upsert(
        "o2",
        upsert("orders")
            .scoped(resolver.clone())
            .key(doc! { "id" => 101 })
            .value(doc! { "id" => 101, "user_id" => 1, "amt" => 4 }),
    )
    .unwrap();
    b.try_upsert(
        "o3",
        upsert("orders")
            .scoped(resolver.clone())
            .key(doc! { "id" => 102 })
            .value(doc! { "id" => 102, "user_id" => 2, "amt" => 7 }),
    )
    .unwrap();
    let seed = execute_built("prod", b.build());
    let _ = handler
        .handle(
            &session,
            &encode(&seed),
            &ConnectionServices::without_push(0),
        )
        .await
        .unwrap();

    // alice's orders: read user, then read orders WHERE user_id = $query
    // reference into the first result.
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.clone()]);
    let user_h = b
        .try_query(
            "user",
            Query::from("users")
                .with_scope(resolver.clone())
                .where_eq("name", "alice"),
        )
        .expect("user query registers");
    let user_id = user_h
        .first()
        .field(
            resolver.as_ref(),
            [shamir_query_builder::val::NavStepInput::Key(
                "id".to_string(),
            )],
        )
        .expect("query ref field");
    b.try_query(
        "user_orders",
        Query::from("orders")
            .with_scope(resolver.clone())
            .where_eq("user_id", user_id),
    )
    .expect("orders query registers");
    let chained = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&chained),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let resp = match res {
        DbResponse::Batch { response } => response,
        other => panic!("expected Batch, got {:?}", other),
    };

    // Both aliases are returned.
    let user = resp.results.get(&OpSlot(0)).expect("user result");
    assert_eq!(user.records.len(), 1, "alice exists once");
    let orders = resp.results.get(&OpSlot(1)).expect("orders result");
    assert_eq!(orders.records.len(), 2, "alice has 2 orders");

    // Execution plan must show that `user_orders` is in a later stage than
    // `user` (dependency was honoured by the planner).
    let user_stage = resp
        .execution_plan
        .iter()
        .position(|stage| stage.contains(&OpSlot(0)))
        .expect("user in plan");
    let orders_stage = resp
        .execution_plan
        .iter()
        .position(|stage| stage.contains(&OpSlot(1)))
        .expect("user_orders in plan");
    assert!(
        orders_stage > user_stage,
        "user_orders must run after user (got stages {} and {})",
        orders_stage,
        user_stage,
    );
}

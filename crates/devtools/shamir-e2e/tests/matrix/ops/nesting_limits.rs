//! Every nesting limit against a live server: one below the bound and exactly
//! at it the request is not refused for depth; one above it the refusal is
//! `nesting_too_deep`, names the bound, is not retryable and asks for a
//! simpler request.

use std::rc::Rc;

use shamir_client::builder::batch::subscribe::{SourceBuilder, Subscribe};
use shamir_client::builder::batch::{Batch, IntoBatchOp};
use shamir_client::builder::ddl;
use shamir_client::builder::dict::FieldResolver;
use shamir_client::builder::write::{insert, upsert};
use shamir_client::builder::{doc, Query, SchemaMigration};
use shamir_client::schema_migration::{ApplicationMigrationSet, SchemaMigrationTarget};
use shamir_client::{BatchRequest, BatchResponse, Client, ClientAction, ClientError};
use shamir_collections::TMap;
use shamir_connect::common::msgpack_extent::max_container_depth;
use shamir_query_builder::application_schema_plan;
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationMetadata, SchemaMigrationOp, SchemaMigrationPlanRequest,
    SchemaMigrationPredecessor, SchemaMigrationSubmission,
};
use shamir_query_types::admin::types::schema_ops::SetTableSchemaOp;
use shamir_query_types::admin::types::{ConstraintsDto, FieldRuleDto};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::filter::{Filter, FilterValue, ValueCompareOp};
use shamir_query_types::read::{
    BindingSlot, FieldId, IdPath, OutputSlot, SelectExpr, SelectExprValue, SelectItem,
};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::{DbRequest, WireFaultCode, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::write::DVal;
use shamir_query_types::TableRef;
use shamir_types::types::record_id::RecordId;

use crate::common::{boot, create_db_and_items, options, repo_field_dict, Matrix};

async fn setup(matrix: &Matrix, db: &str) -> (Client, Rc<dyn FieldResolver>) {
    let client = Client::connect(options(matrix.tcp)).await.expect("connect");
    create_db_and_items(&client, db).await;
    let dict = repo_field_dict(&client, db, "main", &["sku", "qty"]).await;
    (client, dict)
}

fn assert_refused(result: Result<BatchResponse, ClientError>, limit: u64, case: &str) {
    let error = result.expect_err(case);
    let ClientError::Db { code, message, .. } = &error else {
        panic!("{case}: expected a typed refusal, got {error:?}")
    };
    assert_eq!(code, "nesting_too_deep", "{case}: {message}");
    assert!(
        message.ends_with(&format!(" limit={limit}")),
        "{case}: {message}"
    );
    assert!(!error.is_retryable(), "{case}");
    assert_eq!(
        error.client_action(),
        Some(ClientAction::SimplifyRequest),
        "{case}"
    );
}

fn read_request(dict: &Rc<dyn FieldResolver>) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_query("r", Query::from("items").with_scope(dict.clone()))
        .expect("query builds");
    batch.build()
}

fn filtered_request(dict: &Rc<dyn FieldResolver>, filter: Filter) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_query(
            "r",
            Query::from("items").with_scope(dict.clone()).where_(filter),
        )
        .expect("query builds");
    batch.build()
}

/// A filter whose deepest node sits at `depth`: `Not`s over a comparison of
/// two literals, which are one level below it.
fn filter_of_depth(depth: usize) -> Filter {
    let leaf = Filter::ValueCompare {
        left: FilterValue::Int(1),
        cmp: ValueCompareOp::Eq,
        right: FilterValue::Int(1),
    };
    (0..depth - 2).fold(leaf, |filter, _| Filter::Not {
        filter: Box::new(filter),
    })
}

/// `inner` wrapped in one sub-batch.
fn nest(inner: BatchRequest) -> BatchRequest {
    let mut outer = Batch::new();
    outer.id(1);
    outer.sub_batch_no_bind("s", inner);
    outer.build()
}

/// A request whose encoded body is exactly `depth` containers deep, made of
/// value arrays in a filter. An array level adds two containers, so a
/// sub-batch around the read covers the other parity.
fn body_of_depth(db: &str, dict: &Rc<dyn FieldResolver>, depth: usize) -> BatchRequest {
    let candidate = |arrays: usize, wrapped: bool| {
        let value = (0..arrays).fold(FilterValue::Int(1), |inner, _| {
            FilterValue::Array(vec![inner])
        });
        let filter = Filter::ValueCompare {
            left: value,
            cmp: ValueCompareOp::Eq,
            right: FilterValue::Int(1),
        };
        let request = filtered_request(dict, filter);
        if wrapped {
            nest(request)
        } else {
            request
        }
    };
    let measure = |request: &BatchRequest| {
        let bytes = wire_encode(&DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: db.to_string(),
            batch: request.clone(),
        })
        .expect("encode");
        max_container_depth(&bytes).expect("scan")
    };
    const PROBE: usize = 16;
    for wrapped in [false, true] {
        let base = measure(&candidate(PROBE, wrapped));
        let step = measure(&candidate(PROBE + 1, wrapped)) - base;
        let request = candidate(PROBE + (depth - base) / step, wrapped);
        if measure(&request) == depth {
            return request;
        }
    }
    panic!("no fixture of depth {depth}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn request_body_containers_are_bounded_at_256() {
    let matrix = boot().await;
    let db = "nest_body";
    let (client, dict) = setup(&matrix, db).await;

    // At the raw bound the body passes the gate and the tighter filter bound
    // is the one that refuses it.
    for depth in [255, 256] {
        let request = body_of_depth(db, &dict, depth);
        assert_refused(client.execute(db, request).await, 64, "body within 256");
    }
    let request = body_of_depth(db, &dict, 257);
    assert_refused(client.execute(db, request).await, 256, "body 257");
    client.ping().await.expect("the session survives");

    client.close().await;
    matrix.shutdown().await;
}

/// `levels` sub-batches around one read; every level declares `max_nesting`.
fn nested_batches(dict: &Rc<dyn FieldResolver>, levels: usize, max_nesting: usize) -> BatchRequest {
    let mut request = read_request(dict);
    request.limits.max_nesting_depth = max_nesting;
    for _ in 0..levels {
        request = nest(request);
        request.limits.max_nesting_depth = max_nesting;
    }
    request
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nested_batches_are_bounded_by_the_request_and_the_decoder() {
    let matrix = boot().await;
    let db = "nest_batch";
    let (client, dict) = setup(&matrix, db).await;

    // The default request limit of 4 nesting levels, checked by the planner.
    for levels in [3, 4] {
        let request = nested_batches(&dict, levels, 4);
        client.execute(db, request).await.expect("within the limit");
    }
    let request = nested_batches(&dict, 5, 4);
    assert_refused(client.execute(db, request).await, 4, "planner");

    // The decode bound of 10 operations inside each other: `levels` wrappers
    // hold `levels + 1` operations.
    for levels in [8, 9] {
        let request = nested_batches(&dict, levels, 64);
        client.execute(db, request).await.expect("within the bound");
    }
    let request = nested_batches(&dict, 10, 64);
    assert_refused(client.execute(db, request).await, 10, "decode");

    client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn filters_and_expressions_are_bounded_at_64() {
    let matrix = boot().await;
    let db = "nest_filter";
    let (client, dict) = setup(&matrix, db).await;

    // WHERE filter, checked after decode.
    for depth in [63, 64] {
        let request = filtered_request(&dict, filter_of_depth(depth));
        client.execute(db, request).await.expect("within the bound");
    }
    let request = filtered_request(&dict, filter_of_depth(65));
    assert_refused(client.execute(db, request).await, 64, "filter");

    // Sub-batch bind value, checked by the raw walk before decode. `levels`
    // arrays around a scalar put it at depth `levels + 1`.
    let bound = |levels: usize| {
        let value = (0..levels).fold(FilterValue::Int(1), |inner, _| {
            FilterValue::Array(vec![inner])
        });
        let mut bind = TMap::default();
        bind.insert(BindingSlot(0), value);
        let mut outer = Batch::new();
        outer.id(1);
        outer.sub_batch("s", read_request(&dict), bind);
        outer.build()
    };
    for levels in [62, 63] {
        client
            .execute(db, bound(levels))
            .await
            .expect("within the bound");
    }
    assert_refused(client.execute(db, bound(64)).await, 64, "bind value");

    // Select expression.
    let selected = |adds: usize| {
        let leaf = || SelectExpr::Literal {
            value: SelectExprValue::Int(1),
        };
        let expr = (0..adds).fold(leaf(), |inner, _| SelectExpr::Add {
            left: Box::new(inner),
            right: Box::new(leaf()),
        });
        let mut request = read_request(&dict);
        for entry in request.queries.values_mut() {
            if let BatchOp::Read(query) = &mut entry.op {
                query.select.items = vec![SelectItem::Expression {
                    expr: expr.clone(),
                    alias: OutputSlot(0),
                }];
            }
        }
        request
    };
    for adds in [62, 63] {
        client
            .execute(db, selected(adds))
            .await
            .expect("within the bound");
    }
    assert_refused(client.execute(db, selected(64)).await, 64, "expression");

    // Subscription source filter.
    let subscribed = |depth: usize| {
        let source = SourceBuilder::table(TableRef::with_repo("main", "items"))
            .filter(filter_of_depth(depth))
            .build();
        let mut batch = Batch::new();
        batch.id(1);
        batch.subscribe("sub", Subscribe::source(source).build());
        batch.build()
    };
    // Within the bound only the depth verdict is asserted.
    for depth in [63, 64] {
        if let Err(ClientError::Db { code, message, .. }) =
            client.execute(db, subscribed(depth)).await
        {
            assert_ne!(code, "nesting_too_deep", "{message}");
        }
    }
    assert_refused(client.execute(db, subscribed(65)).await, 64, "subscribe");

    client.close().await;
    matrix.shutdown().await;
}

/// `levels` arrays around an integer.
fn dval_arrays(levels: usize) -> DVal {
    (0..levels).fold(DVal::Int(1), |inner, _| DVal::Array(vec![inner]))
}

fn record(dict: &Rc<dyn FieldResolver>, levels: usize) -> DVal {
    let qty = dict.field("qty").expect("qty is interned");
    let mut map = TMap::default();
    map.insert(qty, dval_arrays(levels));
    DVal::Map(map)
}

/// A map of `levels` arrays puts its scalar at depth `levels + 1`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn records_and_write_operands_are_bounded_at_64() {
    let matrix = boot().await;
    let db = "nest_record";
    let (client, dict) = setup(&matrix, db).await;

    let inserting = |levels: usize, transactional: bool| {
        let mut batch = Batch::new();
        batch.id(1);
        if transactional {
            batch.transactional();
        }
        batch
            .try_insert(
                "i",
                insert("items").row_dval(record(&dict, levels)),
                dict.as_ref(),
            )
            .expect("insert builds");
        batch.build()
    };
    for levels in [62, 63] {
        client
            .execute(db, inserting(levels, false))
            .await
            .expect("within the bound");
    }
    // 255 arrays reach the raw bound of the record (256 containers) and are
    // still refused by the tighter record bound.
    for levels in [64, 255] {
        let result = client.execute(db, inserting(levels, false)).await;
        assert_refused(result, 64, "insert record");
    }
    // Inside a transaction the abort carries the same code and bound.
    let info = match client.execute(db, inserting(64, true)).await {
        Ok(response) => response.transaction.expect("transaction info"),
        Err(ClientError::TransactionOutcome(info)) => *info,
        Err(other) => panic!("expected an aborted transaction, got {other:?}"),
    };
    let fault = info.reason.expect("abort fault");
    assert_eq!(fault.code, WireFaultCode::NestingTooDeep);
    assert_eq!(fault.numeric_limit, Some(64));

    let setting = |levels: usize| {
        let mut batch = Batch::new();
        batch.id(1);
        batch
            .try_upsert(
                "w",
                upsert("items")
                    .scoped(dict.clone())
                    .key(doc! { "sku" => "k" })
                    .value(doc! { "sku" => "k", "qty" => 1 }),
            )
            .expect("upsert builds");
        let mut request = batch.build();
        for entry in request.queries.values_mut() {
            if let BatchOp::Set(set) = &mut entry.op {
                set.value = record(&dict, levels);
            }
        }
        request
    };
    for levels in [62, 63] {
        client
            .execute(db, setting(levels))
            .await
            .expect("within the bound");
    }
    assert_refused(client.execute(db, setting(64)).await, 64, "write operand");

    client.close().await;
    matrix.shutdown().await;
}

/// The plan of a migration whose schema default nests `levels` arrays; its
/// checksum is never reached when the depth is refused.
async fn plan_default(
    client: &Client,
    db: &str,
    target: SchemaMigrationTarget,
    levels: usize,
) -> Result<BatchResponse, ClientError> {
    let default = (0..levels).fold(FilterValue::Int(1), |inner, _| {
        FilterValue::Array(vec![inner])
    });
    let operation = SchemaMigrationOp::SetTableSchema(Box::new(SetTableSchemaOp {
        set_table_schema: "items".to_string(),
        repo: "main".to_string(),
        schema: vec![FieldRuleDto {
            path: IdPath::new(vec![FieldId::new(1).expect("nonzero")]).expect("path"),
            r#type: "list".to_string(),
            constraints: ConstraintsDto {
                default: Some(default),
                ..Default::default()
            },
            keyset_safe: false,
        }],
        expected_version: None,
    }));
    let request = SchemaMigrationPlanRequest {
        protocol_version: 1,
        target,
        expected_predecessor: SchemaMigrationPredecessor {
            migration_id: None,
            ordinal: 0,
            checksum: [0; 32],
        },
        migrations: vec![SchemaMigrationSubmission {
            metadata: SchemaMigrationMetadata {
                id: "deep".to_string(),
                ordinal: 1,
                display_name: "deep default".to_string(),
                canonical_version: 1,
            },
            function_dependencies: Vec::new(),
            operations: vec![operation],
            checksum: [0; 32],
        }],
    };
    let mut batch = Batch::new();
    batch.id(1);
    batch.op("plan", application_schema_plan(request));
    client.execute(db, batch.build()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migration_schema_defaults_are_bounded_at_64() {
    let matrix = boot().await;
    let db = "nest_migration";
    let (client, _dict) = setup(&matrix, db).await;

    // The serving identity is echoed by a status for a wrong one.
    let body = SchemaMigration::new("probe", 1, "probe")
        .op(ddl::create_table("probe").repo("main").into_batch_op())
        .expect("admitted operation")
        .build()
        .expect("body");
    let set = ApplicationMigrationSet::new(vec![body]).expect("set");
    let wrong = SchemaMigrationTarget {
        database_identity: RecordId::from_ts_seq(1, 1),
    };
    let database_identity = client
        .status(db, wrong, &set)
        .await
        .expect("status")
        .reported_target
        .database_identity;
    let target = SchemaMigrationTarget { database_identity };

    for levels in [63, 64] {
        let result = plan_default(&client, db, target, levels).await;
        let Err(ClientError::Db { code, message, .. }) = result else {
            panic!("the dummy checksum must be refused: {result:?}")
        };
        assert_ne!(code, "nesting_too_deep", "{message}");
    }
    let result = plan_default(&client, db, target, 65).await;
    assert_refused(result, 64, "schema default");

    client.close().await;
    matrix.shutdown().await;
}

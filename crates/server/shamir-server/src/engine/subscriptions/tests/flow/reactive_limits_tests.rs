//! Finding 2b-ii regression: reactive `Batch` deliveries must honour the
//! operator-configured `BatchLimits`, not `BatchLimits::default()`.
//!
//! A cheap external insert can fan out to N reactive re-queries under the
//! subscribing actor's identity; those re-queries must be bounded by the
//! actor's configured limits. We prove this by driving the reactive wrapper
//! with a restrictive limit (`max_queries = 0`) and asserting the resulting
//! payload is the tagged reactive FAILURE root — whereas default limits
//! succeed. (The named body codec is removed on the field-id wire, so the
//! payload no longer carries error prose; the tagged numeric root is the
//! observable contract.)

use std::sync::Arc;

use shamir_db::access::Actor;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_types::batch::{BatchLimits, ExecPolicy, SubBatchOp};
use shamir_query_types::subscription_wire::{decode_subscription_data, SubscriptionData};
use shamir_tx::changefeed::RecordChange;
use shamir_tx::ChangeOp;

use crate::subscriptions::flow::reactive::execute_reactive_batch;

fn dummy_change() -> RecordChange {
    RecordChange {
        table: "users".into(),
        key: bytes::Bytes::from_static(b"k"),
        op: ChangeOp::Put,
        value: None,
    }
}

fn sub_batch() -> SubBatchOp {
    let query = Query::with_repo("main", "users")
        .build()
        .expect("query builder");
    let mut b = Batch::new();
    b.query("_q", query);
    b.return_all();
    SubBatchOp {
        batch: b.build(),
        bind: Default::default(),
    }
}

#[tokio::test]
async fn reactive_batch_honours_restrictive_query_limits() {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    // The reactive wrapper is executed against a real database; create it so
    // `execute_as` reaches the planner (where the query-limit check lives)
    // rather than failing early on "database not found".
    db.create_db("test_db").await.expect("create_db");
    // The reactive wrapper references repo "main"/"users"; create them so
    // the default-limits run reaches the planner and succeeds instead of
    // failing early on the missing repo (which would also surface as a
    // failure payload and mask the limit assertion).
    db.add_repo(
        "test_db",
        shamir_db::engine::repo::RepoConfig::new(
            "main",
            shamir_db::engine::repo::BoxRepoFactory::in_memory(),
        )
        .add_table(shamir_db::engine::table::TableConfig::new("users")),
    )
    .await
    .expect("add repo");
    let change = dummy_change();
    let sb = sub_batch();

    // Restrictive operator limit: 0 queries allowed. The reactive wrapper
    // holds exactly one query, so honouring this limit must fail the batch.
    let restrictive = BatchLimits {
        max_queries: 0,
        ..BatchLimits::default()
    };
    let out_restrictive = execute_reactive_batch(
        &db,
        "test_db",
        "main",
        &Actor::System,
        &sb,
        &change,
        1,
        &ExecPolicy {
            caps: restrictive,
            ..ExecPolicy::EMBEDDED
        },
    )
    .await
    .expect("restrictive reactive batch encode");

    // Default (permissive) limit: the same wrapper must NOT be rejected on
    // the query-count limit.
    let out_default = execute_reactive_batch(
        &db,
        "test_db",
        "main",
        &Actor::System,
        &sb,
        &change,
        1,
        &ExecPolicy::EMBEDDED,
    )
    .await
    .expect("default reactive batch encode");

    // The tagged reactive root cleanly distinguishes a limit rejection
    // (failure payload) from success — no error prose rides the numeric
    // payload, so the variant IS the observable.
    assert!(
        matches!(
            decode_subscription_data(&out_restrictive).expect("decode restrictive payload"),
            SubscriptionData::ReactiveError(_)
        ),
        "restrictive max_queries=0 limit must reject the reactive batch \
         (was BatchLimits::default() being used instead of query_limits?)"
    );
    assert!(
        matches!(
            decode_subscription_data(&out_default).expect("decode default payload"),
            SubscriptionData::ReactiveSuccess(_)
        ),
        "default limits must not trigger a query-count rejection"
    );
}

//! Oracle set 3 (brief 464) — nested and TxBatch subscribes are refused
//! and never live handles: a subscribe inside a sub-batch body is refused
//! at pre-validation with `unsupported_operation`, and a subscribe
//! executed inside an interactive transaction (`TxBatch`) is refused by
//! the engine. Neither reserves a slot, spawns a bridge or carries a
//! subscription id.

use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::Actor;
use shamir_query_builder::batch::subscribe::Subscribe;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::wire::admin::{read_audit, read_log, server_metrics};
use shamir_query_builder::{ddl, val};
use shamir_query_types::admin::observe::{ReadAuditReq, ReadLogReq, ServerMetricsReq};
use shamir_query_types::batch::SubBatchOp;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot};
use shamir_query_types::wire::{DbResponse, WireFaultCode, CURRENT_QUERY_LANG_VERSION};

use crate::db_handler::handler::ShamirDbHandler;
use crate::db_handler::subscribe_prevalidate::prepare;
use crate::db_handler::tests::handlers::scope_helpers::repo_scope_and_dict;
use crate::db_handler::tests::handlers::subscribe_handler_tests::sub_db_with_cap;
use crate::subscriptions::SubscriptionRegistry;

fn admin_session(seed: u8) -> Session {
    Session::new(
        [seed; 16],
        "admin".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

#[tokio::test]
async fn nested_sub_batch_subscribe_is_refused_at_prevalidation() {
    let (db, registry, _conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let (_dict, scope) = repo_scope_and_dict(&db, "test_db", "main", &[]).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    let mut inner = Batch::new();
    inner.subscribe("inner_s", Subscribe::table("users").build());
    batch.sub_batch_no_bind("nested", inner.build());
    let request = batch.build();
    let result = prepare(&db, "test_db", &Actor::System, &request).await;
    let Err(refusal) = result else {
        panic!("nested subscribe must be refused at pre-validation");
    };
    assert!(
        matches!(
            *refusal,
            DbResponse::Error { ref fault } if fault.code == WireFaultCode::UnsupportedOperation
        ),
        "nested subscribe is refused with unsupported_operation, got {refusal:?}"
    );
    assert_eq!(
        registry.count(),
        0,
        "a refused nested subscribe reserves no slot and spawns no bridge"
    );
}

#[tokio::test]
async fn a_reactive_delivery_may_not_run_an_audited_operator_action_or_read_the_server() {
    let (db, registry, _conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    for op in [
        ddl::cancel_journal_hold("main", "id"),
        ddl::alter_repo("main").build(),
        read_log(ReadLogReq::default()),
        read_audit(ReadAuditReq::default()),
        server_metrics(ServerMetricsReq::default()),
    ] {
        let name = op.activity_name();
        let mut delivery = Batch::new();
        delivery.op("act", op);
        let delivery = SubBatchOp {
            batch: delivery.build(),
            bind: Default::default(),
        };
        let mut batch = Batch::new();
        batch.subscribe(
            "s",
            Subscribe::table("users").deliver_batch(delivery).build(),
        );
        let result = prepare(&db, "test_db", &Actor::System, &batch.build()).await;
        let Err(refusal) = result else {
            panic!("{name} must be refused in a delivery");
        };
        assert!(
            matches!(
                *refusal,
                DbResponse::Error { ref fault } if fault.code == WireFaultCode::UnsupportedOperation
            ),
            "{name} is refused with unsupported_operation, got {refusal:?}"
        );
    }
    assert_eq!(registry.count(), 0);
}

/// A source filter runs for each change, outside any batch: a value that only
/// a batch or a delivery has compared as nothing, and `ne` let every row by.
#[tokio::test]
async fn a_source_filter_on_a_batch_value_is_refused() {
    let (db, registry, _conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let field = FieldTarget::Source(
        IdPath::new(vec![FieldId::new(11).expect("nonzero field id")]).expect("nonempty path"),
    );
    for value in [
        val::event(val::ReactiveEventField::Key),
        val::param(0),
        FilterValue::query_ref(OpSlot(0)),
    ] {
        let mut op = Subscribe::table("users").build();
        op.subscribe[0].filter = Some(Filter::Ne {
            field: field.clone(),
            value,
        });
        let mut batch = Batch::new();
        batch.subscribe("s", op);
        let result = prepare(&db, "test_db", &Actor::System, &batch.build()).await;
        let Err(refusal) = result else {
            panic!("a batch value in a source filter must be refused");
        };
        assert!(
            matches!(
                *refusal,
                DbResponse::Error { ref fault } if fault.code == WireFaultCode::Validation
            ),
            "refused with validation, got {refusal:?}"
        );
    }
    assert_eq!(registry.count(), 0);
}

fn on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(
                    async move { tokio::time::timeout(Duration::from_secs(30), body()).await },
                )
                .expect("test exceeded 30-second timeout")
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[test]
fn tx_batch_subscribe_is_refused_and_never_a_live_handle() {
    on_big_stack(|| async { tx_batch_subscribe_body().await });
}

async fn tx_batch_subscribe_body() {
    let session = admin_session(32);
    let (db, registry, _conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let (_dict, scope) = repo_scope_and_dict(&db, "test_db", "main", &[]).await;
    let handler = ShamirDbHandler::new(db.clone());
    let DbResponse::TxOpened { tx_handle, .. } = handler
        .tx_begin(
            &session,
            CURRENT_QUERY_LANG_VERSION,
            "test_db",
            "main",
            None,
        )
        .await
    else {
        panic!("the transaction opens");
    };
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch.subscribe("s", Subscribe::table("users").build());
    let response = handler
        .tx_execute(
            &session,
            CURRENT_QUERY_LANG_VERSION,
            "test_db",
            tx_handle,
            batch.build(),
        )
        .await;
    let DbResponse::Error { fault } = &response else {
        panic!(
            "a TxBatch has no activation handler: the subscribe must be refused, got {response:?}"
        );
    };
    assert_eq!(
        fault.code,
        WireFaultCode::UnsupportedOperation,
        "the engine refuses the un-activatable subscribe (unsupported_operation) instead of \
         synthesizing a grant"
    );
    assert_eq!(
        registry.count(),
        0,
        "a subscribe inside a TxBatch reserves no slot"
    );
}

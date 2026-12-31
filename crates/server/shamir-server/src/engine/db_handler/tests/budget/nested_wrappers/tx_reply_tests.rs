//! TxExecute writer handoff, encoded limits and detached worker ownership (#2778).

use shamir_query_types::wire::codec::wire_encode;
use shamir_sync::connection::with_reply_room;

use super::*;
use crate::byte_budget::take_stashed_serialized_response;

async fn checked_reply(
    handler: &ShamirDbHandler,
    session: &Session,
    handle: u64,
    batch: BatchRequest,
    budget: &ByteBudget,
) -> (DbResponse, usize) {
    run_with_guard_slot(async {
        let response = execute(handler, session, handle, batch).await;
        let bytes = take_stashed_serialized_response().expect("writer payload");
        let guard = take_stashed_guard().expect("writer reservation");
        assert_eq!(
            bytes,
            wire_encode(&response).expect("encode returned reply")
        );
        assert_eq!(guard.bytes_reserved(), bytes.len());
        assert_eq!(budget.used(), bytes.len());
        drop(guard);
        assert_eq!(budget.used(), 0);
        (response, bytes.len())
    })
    .await
}

async fn assert_oversized(
    handler: &ShamirDbHandler,
    session: &Session,
    handle: u64,
    mut batch: BatchRequest,
    budget: &ByteBudget,
) {
    batch.limits.max_result_size = 1;
    run_with_guard_slot(async {
        let response = execute(handler, session, handle, batch).await;
        assert_fault(response, WireFaultCode::ResultTooLarge);
        assert!(take_stashed_serialized_response().is_none());
        assert!(take_stashed_guard().is_none());
        assert_eq!(budget.used(), 0);
    })
    .await;
}

#[test]
fn encoded_write_overflow_discards_staged_changes_and_refuses_commit() {
    on_big_stack(|| async {
        let budget = ByteBudget::new(Some(CAP));
        let (handler, session, handle) =
            fixture_with_budget(Duration::from_secs(300), budget.clone()).await;
        // Disable engine metering: only the encoded envelope can trip this limit.
        let handler = handler.with_query_limits(QueryLimitsCap {
            enforce_result_size: false,
            ..QueryLimitsCap::UNLIMITED
        });
        let batch = write_one(&handler).await;
        let (response, len) =
            checked_reply(&handler, &session, handle, batch.clone(), &budget).await;
        assert!(
            matches!(response, DbResponse::TxBatch { .. }),
            "{response:?}"
        );
        assert!(len > 1);
        let it = handler
            .tx_registry
            .get_owned(handle, &session.session_id)
            .expect("live transaction");
        {
            let ctx = it.ctx().lock().await;
            assert!(ctx.as_ref().expect("open context").staged_bytes() > 0);
        }
        assert_oversized(&handler, &session, handle, batch, &budget).await;
        assert!(it.ctx().lock().await.is_none());
        drop(it);
        assert_fault(
            handler.tx_commit(&session, "app", handle).await,
            WireFaultCode::TxNotFound,
        );
        assert_removed(&handler, &session, handle).await;
    });
}

/// The write runs on a detached worker, which does not see the room itself.
#[test]
fn a_reply_without_room_in_a_frame_rolls_the_transaction_back() {
    on_big_stack(|| async {
        let budget = ByteBudget::new(Some(CAP));
        let (handler, session, handle) =
            fixture_with_budget(Duration::from_secs(300), budget.clone()).await;
        let handler = handler.with_query_limits(QueryLimitsCap::UNLIMITED);
        let batch = write_one(&handler).await;
        let roomy = checked_reply(&handler, &session, handle, batch.clone(), &budget);
        let (response, len) = with_reply_room(CAP, roomy).await;
        assert!(
            matches!(response, DbResponse::TxBatch { .. }),
            "{response:?}"
        );

        let narrow = run_with_guard_slot(async {
            let response = execute(&handler, &session, handle, batch).await;
            assert_fault(response, WireFaultCode::ResultTooLarge);
            assert!(take_stashed_serialized_response().is_none());
        });
        with_reply_room(len / 2, narrow).await;
        assert_eq!(budget.used(), 0);
        assert_removed(&handler, &session, handle).await;
    });
}

fn work_error() -> BatchRequest {
    read(BatchLimits {
        max_total_work: 0,
        ..BatchLimits::default()
    })
}

#[test]
fn engine_work_error_is_serialized_and_charged_until_writer_completion() {
    on_big_stack(|| async {
        let budget = ByteBudget::new(Some(CAP));
        let (handler, session, handle) =
            fixture_with_budget(Duration::from_secs(300), budget.clone()).await;
        let handler = handler.with_query_limits(METERED_READS);
        let (response, len) =
            checked_reply(&handler, &session, handle, work_error(), &budget).await;
        assert_fault(response, WireFaultCode::Validation);
        assert!(len > 1);
        assert_removed(&handler, &session, handle).await;
    });
}

#[test]
fn engine_work_error_is_not_a_fixed_refusal_under_one_byte_limit() {
    on_big_stack(|| async {
        let budget = ByteBudget::new(Some(CAP));
        let (handler, session, handle) =
            fixture_with_budget(Duration::from_secs(300), budget.clone()).await;
        let handler = handler.with_query_limits(METERED_READS);
        assert_oversized(&handler, &session, handle, work_error(), &budget).await;
        assert_removed(&handler, &session, handle).await;
    });
}

#[test]
fn typed_unknown_table_keeps_execute_fixed_refusal_allowance() {
    on_big_stack(|| async {
        let budget = ByteBudget::new(Some(CAP));
        let (handler, session, handle) =
            fixture_with_budget(Duration::from_secs(300), budget.clone()).await;
        let handler = handler.with_query_limits(METERED_READS);
        let mut batch = Batch::new();
        batch.limits(BatchLimits {
            max_result_size: 1,
            ..BatchLimits::default()
        });
        batch
            .try_query("missing", Query::from("absent_table"))
            .expect("query registers");
        let (response, len) =
            checked_reply(&handler, &session, handle, batch.build(), &budget).await;
        assert_fault(response, WireFaultCode::UnknownTable);
        assert!((2..=1 + 512).contains(&len));
    });
}

#[test]
fn dropped_write_waiter_leaves_charge_with_parked_worker_until_exit() {
    on_big_stack(|| async {
        let pause = StatementPause::new();
        let budget = ByteBudget::new(Some(CAP));
        let (handler, session, handle, resolver, scope) =
            seeded_fixture(Duration::from_secs(300), 200, Arc::clone(&pause)).await;
        let handler = handler
            .with_query_limits(METERED_READS)
            .with_byte_budget(budget.clone());
        let tasks = handler.owned_mutation_tasks();
        let mut batch = Batch::new();
        batch.scopes([scope]);
        let filter = filter_lte(resolver.as_ref(), "id", 199_i64).expect("filter lowers");
        batch
            .try_delete("d", delete("items").where_(filter).scoped(resolver))
            .expect("delete registers");
        let mut waiter = Box::pin(guarded_execute(&handler, &session, handle, batch.build()));
        tokio::select! {
            () = pause.wait_in_statement() => {}
            (response, _) = waiter.as_mut() => panic!("write never parked: {response:?}"),
        }
        let charged = budget.used();
        assert!(charged > 0);
        drop(waiter);
        tasks.close();
        assert_eq!(budget.used(), charged);
        pause.resume_after_expiry().await;
        tokio::time::timeout(Duration::from_secs(1), tasks.wait())
            .await
            .expect("detached worker exits");
        assert_eq!(budget.used(), 0);
    });
}

/// A request queued behind a running one lets go of its share of the budget
/// when the transaction ends, not when the running one is done.
#[test]
fn a_request_queued_for_the_context_leaves_with_its_transaction() {
    on_big_stack(|| async {
        let budget = ByteBudget::new(Some(CAP));
        let (handler, session, handle) =
            fixture_with_budget(Duration::from_secs(300), budget.clone()).await;
        let handler = handler.with_query_limits(METERED_READS);
        let running = handler
            .tx_registry
            .get_owned(handle, &session.session_id)
            .expect("open transaction");
        let context = running.ctx().lock().await;
        let mut call = Box::pin(guarded_execute(
            &handler,
            &session,
            handle,
            read(BatchLimits::default()),
        ));
        assert_waiting(&mut call).await;
        assert_eq!(budget.used(), RESULT_BUDGET_FLOOR);
        assert!(matches!(
            handler.tx_rollback(&session, "app", handle).await,
            DbResponse::TxRolledBack { .. }
        ));
        let (response, guard) = call.await;
        assert_fault(response, WireFaultCode::TxNotFound);
        assert!(guard.is_none());
        assert_eq!(budget.used(), 0, "released while the context is still held");
        drop(context);
    });
}

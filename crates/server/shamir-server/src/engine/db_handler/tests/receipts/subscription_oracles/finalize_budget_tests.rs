//! `finalize_reply`'s checked budget reconciliation (#2617): an encoded
//! reply larger than its upfront estimate is charged only while the cap and
//! the session's reply-budget share have room. One byte beyond the share is
//! refused (`server_busy`) without stashing anything; exact and
//! underestimated replies reconcile to the measured size and stash; a
//! smaller reply shrinks the reservation to the measured size.

use shamir_collections::TMap;
use shamir_db::types::value::QueryValue;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::QueryResult;
use shamir_query_types::wire::DbResponse;

use crate::byte_budget::{
    run_with_guard_slot, take_stashed_guard, take_stashed_serialized_response, ByteBudget,
    ByteBudgetGuard,
};
use crate::db_handler::subscribe_handler::{encode_activation_reply, finalize_reply};
use crate::engine::subscriptions::core::payload::dval_from_query_value;

/// A minimal batch reply with a FIXED `execution_time_us` and a `sub`
/// string of `pad_len` bytes, so the encoded length is stable and tunable.
/// Mirrors `ack_limit_tests::response_with_results` (explicit fields +
/// `remap_slots`).
fn plain_reply(pad_len: usize) -> DbResponse {
    let mut results: TMap<String, QueryResult> = Default::default();
    results.insert(
        "s".to_string(),
        QueryResult {
            value: Some(QueryResultValue::Call(dval_from_query_value(
                &QueryValue::Str("p".repeat(pad_len)),
                None,
            ))),
            ..Default::default()
        },
    );
    DbResponse::Batch {
        response: BatchResponse {
            id: 1,
            results: super::projected_reply_walk::remap_slots(results),
            execution_plan: vec![],
            edge_provenance: Default::default(),
            execution_time_us: 5,
            transaction: None,
            interner_delta: Default::default(),
        },
    }
}

fn encoded_len(reply: &DbResponse) -> usize {
    let (encoded, projected) = encode_activation_reply(reply, None);
    assert!(!projected, "a plain reply is not projected");
    encoded.expect("plain reply encodes").len()
}

fn encoded_bytes(reply: &DbResponse) -> Vec<u8> {
    let (encoded, _) = encode_activation_reply(reply, None);
    encoded.expect("plain reply encodes")
}

/// Drive `finalize_reply` with `guard`, scoped like a real dispatch task;
/// returns the refusal (if any) plus whatever serialized reply and guard
/// were stashed for the writer.
async fn finalize_with_guard(
    reply: &DbResponse,
    guard: Option<ByteBudgetGuard>,
) -> (Option<DbResponse>, Option<Vec<u8>>, Option<ByteBudgetGuard>) {
    run_with_guard_slot(async {
        let refusal = finalize_reply(reply, None, false, usize::MAX, guard);
        let stashed = take_stashed_serialized_response();
        let guard = take_stashed_guard();
        (refusal, stashed, guard)
    })
    .await
}

/// Assert the canonical `server_busy` budget refusal: nothing stashed.
fn assert_budget_refused(refusal: &Option<DbResponse>, stashed: &Option<Vec<u8>>) {
    let Some(DbResponse::Error { fault }) = refusal else {
        panic!("a reply past the budget must refuse, got {refusal:?}");
    };
    assert_eq!(
        crate::db_handler::db_fault_label(fault),
        "server_busy",
        "a budget refusal is `server_busy`, not a size refusal"
    );
    assert!(stashed.is_none(), "the refused reply is never stashed");
}

/// An underestimated reply within the session's share reconciles to the
/// measured size and is stashed for the writer.
#[tokio::test]
async fn underestimated_reply_grows_within_the_share_and_stashes() {
    let reply = plain_reply(1);
    let total = encoded_len(&reply);
    let budget = ByteBudget::new(Some(total * 2));
    let session = [0xA1; 32];
    let guard = budget.acquire_for_session(session, total - 1).await;

    let expected = encoded_bytes(&reply);
    let (refusal, stashed, stashed_guard) = finalize_with_guard(&reply, Some(guard)).await;
    assert!(refusal.is_none(), "the underestimate fits the share");
    assert_eq!(stashed.as_ref(), Some(&expected));
    let stashed_guard = stashed_guard.expect("the reply stashes its guard");
    assert_eq!(stashed_guard.bytes_reserved(), total);
    assert_eq!(budget.used(), total);
}

/// SAME-session pre-held byte: the session's share is fully occupied after
/// the second request's estimate (`1 + total - 1 == share`), so the reply's
/// one growth byte refuses; the refused second reservation is dropped by
/// `finalize_reply` itself, leaving exactly the pre-held byte charged; the
/// competitor still gets its whole reply; an exact retry on the released
/// budget is accepted with zero growth.
#[tokio::test]
async fn same_session_preheld_byte_makes_one_growth_byte_refuse() {
    let reply = plain_reply(3);
    let total = encoded_len(&reply);
    // Share = cap / 2 = `total`: 1 pre-held + (total - 1) estimate fills it.
    let budget = ByteBudget::new(Some(total * 2));
    let session = [0xA1; 32];
    let competitor = [0xB2; 32];

    let preheld = budget.acquire_for_session(session, 1).await;
    let second = budget.acquire_for_session(session, total - 1).await;
    assert_eq!(budget.used(), total, "the share is exactly full");

    let (refusal, stashed, stashed_guard) = finalize_with_guard(&reply, Some(second)).await;
    assert_budget_refused(&refusal, &stashed);
    assert!(
        stashed_guard.is_none(),
        "a refused finalization holds no writer guard"
    );
    // `finalize_reply` dropped the refused second reservation: only the
    // pre-held byte remains charged.
    assert_eq!(budget.used(), 1);

    // The competitor (another session) still gets its whole reply.
    let competitor_reply = plain_reply(3);
    let competitor_guard = budget.acquire_for_session(competitor, total).await;
    let (competitor_refusal, competitor_stash, competitor_stashed_guard) =
        finalize_with_guard(&competitor_reply, Some(competitor_guard)).await;
    assert!(
        competitor_refusal.is_none(),
        "the competing session must not be blocked: {competitor_refusal:?}"
    );
    assert!(competitor_stash.is_some());
    let competitor_stashed_guard = competitor_stashed_guard.expect("competitor guard");
    assert_eq!(competitor_stashed_guard.bytes_reserved(), total);
    drop(competitor_stashed_guard);
    drop(competitor_stash);

    // Release everything; an EXACT estimate is then accepted with zero
    // growth.
    drop(preheld);
    let exact = budget.acquire_for_session(session, total).await;
    let (refusal, stashed, stashed_guard) = finalize_with_guard(&reply, Some(exact)).await;
    assert!(refusal.is_none(), "an exact estimate needs no growth");
    assert!(stashed.is_some());
    let stashed_guard = stashed_guard.expect("exact retry stashes");
    assert_eq!(
        stashed_guard.bytes_reserved(),
        total,
        "zero growth keeps the reservation at the measured size"
    );
    drop(stashed_guard);
    drop(stashed);
    assert_eq!(budget.used(), 0);
}

/// A competitor plus a one-byte third holder make the growth byte a GLOBAL
/// refusal (`used + 1` would be `2 * total + 1 > cap`): same `server_busy`,
/// nothing stashed, and the refused estimate is released by
/// `finalize_reply` itself — only the competitor's reply and the third
/// holder's byte stay charged.
#[tokio::test]
async fn global_full_budget_refuses_the_growth_byte() {
    let reply = plain_reply(3);
    let total = encoded_len(&reply);
    let budget = ByteBudget::new(Some(total * 2));
    let competitor = [0xC3; 32];
    let third = [0xD4; 32];
    let session = [0xA1; 32];

    let competitor_guard = budget.acquire_for_session(competitor, total).await;
    let third_guard = budget.acquire_for_session(third, 1).await;
    let guard = budget.acquire_for_session(session, total - 1).await;
    assert_eq!(budget.used(), total * 2, "the global gate is exactly full");

    let (refusal, stashed, stashed_guard) = finalize_with_guard(&reply, Some(guard)).await;
    assert_budget_refused(&refusal, &stashed);
    assert!(
        stashed_guard.is_none(),
        "a refused finalization holds no writer guard"
    );
    // The refused estimate was dropped by `finalize_reply` itself.
    assert_eq!(budget.used(), total + 1);
    drop(third_guard);
    drop(competitor_guard);
    assert_eq!(budget.used(), 0);
}

/// A reply smaller than its estimate shrinks the reservation down to the
/// measured size; nothing is over-charged.
#[tokio::test]
async fn a_smaller_reply_shrinks_the_reservation() {
    let big = plain_reply(64);
    let total = encoded_len(&big);
    let small = plain_reply(1);
    let small_len = encoded_len(&small);
    assert!(small_len < total);
    let budget = ByteBudget::new(Some(total * 2));
    let session = [0xA1; 32];
    let guard = budget.acquire_for_session(session, total).await;

    let expected = encoded_bytes(&small);
    let (refusal, stashed, stashed_guard) = finalize_with_guard(&small, Some(guard)).await;
    assert!(refusal.is_none(), "a smaller reply always fits");
    assert_eq!(stashed.as_ref(), Some(&expected));
    let stashed_guard = stashed_guard.expect("the reply stashes its guard");
    assert_eq!(
        stashed_guard.bytes_reserved(),
        small_len,
        "the reservation shrinks to the measured size"
    );
    drop(stashed_guard);
    drop(stashed);
    assert_eq!(budget.used(), 0);
}

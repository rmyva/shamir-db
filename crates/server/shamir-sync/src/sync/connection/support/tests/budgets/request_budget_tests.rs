//! The shared budget of request bodies, at the admission and at the TCP reader.

use std::future::Future;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::io::{duplex, AsyncWriteExt};

use crate::byte_budget::ByteBudget;
use crate::connection::{RequestBudget, UNCHARGED_REQUEST_BYTES};
use crate::framer::{FrameReader, Framer, FramerError, TcpFramer};

const BIG: usize = UNCHARGED_REQUEST_BYTES + 1;

fn budget(cap: usize, wait: Duration) -> (ByteBudget, RequestBudget) {
    let bytes = ByteBudget::new(Some(cap));
    (bytes.clone(), RequestBudget::new(bytes, wait))
}

#[tokio::test(start_paused = true)]
async fn small_bodies_are_free_and_big_ones_wait_or_are_refused() {
    let (bytes, request) = budget(BIG, Duration::from_secs(1));
    let held = request.admit(BIG).await.unwrap().unwrap();
    assert_eq!(bytes.used(), BIG);
    // Neither an empty nor a largest-uncharged body waits for the big one.
    assert!(request.admit(0).await.unwrap().is_none());
    assert!(request
        .admit(UNCHARGED_REQUEST_BYTES)
        .await
        .unwrap()
        .is_none());
    assert!(matches!(request.admit(BIG).await, Err(FramerError::Busy)));
    drop(held);
    assert!(request.admit(BIG).await.unwrap().is_some());
    assert_eq!(bytes.used(), 0);
}

/// The old reader took the whole body into memory whatever else was held.
#[tokio::test(start_paused = true)]
async fn the_tcp_reader_leaves_the_body_on_the_wire_without_room() {
    let (bytes, request) = budget(BIG, Duration::from_secs(1));
    let _held = bytes.acquire(BIG).await;
    let (server, mut client) = duplex(4 * BIG);
    let (mut reader, _writer) = TcpFramer::new(server).split();
    client.write_all(&(BIG as u32).to_be_bytes()).await.unwrap();
    client.write_all(&vec![0; BIG]).await.unwrap();
    let mut buf = Vec::new();
    let refused = reader.read_frame_admitted(BIG, &mut buf, &request).await;
    assert!(matches!(refused, Err(FramerError::Busy)));
    assert!(buf.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_charged_body_is_held_until_dropped_and_must_arrive_in_time() {
    let (bytes, request) = budget(4 * BIG, Duration::from_secs(1));
    let (server, mut client) = duplex(4 * BIG);
    let (mut reader, _writer) = TcpFramer::new(server).split();
    client.write_all(&(BIG as u32).to_be_bytes()).await.unwrap();
    client.write_all(&vec![7; BIG]).await.unwrap();
    let mut buf = Vec::new();
    let guard = reader
        .read_frame_admitted(BIG, &mut buf, &request)
        .await
        .unwrap();
    assert_eq!((buf.len(), bytes.used()), (BIG, BIG));
    drop(guard);
    assert_eq!(bytes.used(), 0);

    // A header without its body gives the bytes back at the deadline.
    client.write_all(&(BIG as u32).to_be_bytes()).await.unwrap();
    let stalled = reader.read_frame_admitted(BIG, &mut buf, &request).await;
    assert!(matches!(stalled, Err(FramerError::Io(_))));
    assert_eq!(bytes.used(), 0);
}

/// CR #2597 — one account can never hold more than `cap / 16` charged
/// bytes, while other accounts still get theirs from the same cap.
#[tokio::test(start_paused = true)]
async fn one_account_share_is_capped_and_others_are_unaffected() {
    // share = cap / SHARE_HOLDERS_PER_BUDGET = BIG exactly.
    let (bytes, request) = budget(16 * BIG, Duration::from_secs(1));
    let alice = [0xAA_u8; 16];
    let bob = [0xBB_u8; 16];

    let first = request.admit_for(alice, BIG).await.unwrap().unwrap();
    assert_eq!(bytes.used(), BIG);
    // Alice's share is spent: refused WITHOUT waiting on the global gate.
    assert!(matches!(
        request.admit_for(alice, BIG).await,
        Err(FramerError::Busy)
    ));
    // Bob still gets his share of the same cap.
    let second = request.admit_for(bob, BIG).await.unwrap().unwrap();
    assert_eq!(bytes.used(), 2 * BIG);
    assert!(matches!(
        request.admit_for(bob, BIG).await,
        Err(FramerError::Busy)
    ));

    // Release restores the share for the SAME account.
    drop(first);
    let again = request.admit_for(alice, BIG).await.unwrap().unwrap();
    drop(second);
    drop(again);
    assert_eq!(bytes.used(), 0);
}

/// CR #2597 — a bound connection charges its stamped account; before the
/// stamp (and for an unbounded budget) the charge is global only.
#[tokio::test(start_paused = true)]
async fn a_bound_connection_charges_its_stamped_account() {
    let (bytes, mut request) = budget(16 * BIG, Duration::from_secs(1));
    let carol = [0xCC_u8; 16];
    request.set_holder(&carol);
    let held = request.admit(BIG).await.unwrap().unwrap();
    assert_eq!(bytes.used(), BIG);
    assert!(matches!(request.admit(BIG).await, Err(FramerError::Busy)));
    drop(held);
    assert!(request.admit(BIG).await.unwrap().is_some());

    // An unbounded budget never refuses, share or not.
    let mut free = RequestBudget::new(ByteBudget::unbounded(), Duration::from_secs(1));
    free.set_holder(&carol);
    assert!(free.admit(BIG).await.unwrap().is_some());
    assert!(free.admit(BIG).await.unwrap().is_some());
}

/// CR #2597 — the REST-side non-blocking charge: room admits, a spent share
/// refuses immediately.
#[test]
fn try_admit_charges_without_waiting() {
    let request = RequestBudget::new(ByteBudget::new(Some(16 * BIG)), Duration::from_secs(30));
    let dave = [0xDD_u8; 16];
    let first = request.try_admit_for(dave, BIG).unwrap().unwrap();
    assert!(matches!(
        request.try_admit_for(dave, BIG),
        Err(FramerError::Busy)
    ));
    drop(first);
    assert!(request.try_admit_for(dave, BIG).unwrap().is_some());
}

/// CR #2597 — the share boundary is precise: a body of exactly the share is
/// admitted, one byte beyond it is refused BEFORE the global gate, and an
/// empty (uncharged) body bypasses without any charge even while the
/// account sits at its share.
#[tokio::test(start_paused = true)]
async fn account_at_share_admits_exactly_and_one_byte_refuses() {
    let (bytes, request) = budget(16 * BIG, Duration::from_secs(1));
    let alice = [0x21_u8; 16];

    let at_share = request.admit_for(alice, BIG).await.unwrap().unwrap();
    assert_eq!(bytes.used(), BIG, "an at-share body is admitted exactly");
    assert!(
        matches!(
            request.admit_for(alice, BIG + 1).await,
            Err(FramerError::Busy)
        ),
        "one byte beyond the share refuses without waiting",
    );
    // Empty and largest-uncharged keyed bodies bypass: no charge, no wait.
    assert!(request.admit_for(alice, 0).await.unwrap().is_none());
    assert!(request
        .admit_for(alice, UNCHARGED_REQUEST_BYTES)
        .await
        .unwrap()
        .is_none());
    assert_eq!(bytes.used(), BIG);
    drop(at_share);
    assert_eq!(bytes.used(), 0);
    // `ShareLedger::charge` refuses `bytes > share` even on an empty line:
    // the request path has NO oversized escape.
    assert!(matches!(
        request.admit_for(alice, BIG + 1).await,
        Err(FramerError::Busy)
    ));
    assert_eq!(bytes.used(), 0);
}

/// CR #2597 — cancellation during the global wait restores the account:
/// the share lease drops with the cancelled future, so nothing stays
/// charged and the same account's next charge succeeds untouched.
/// Deterministic polling (a manual single poll) proves the wait was
/// entered and pending before cancellation.
#[tokio::test]
async fn cancelling_a_global_wait_restores_the_account_share() {
    // cap 16 * BIG -> share = BIG exactly; the hog fills the whole cap, so
    // any keyed charge parks on the global gate.
    let (bytes, request) = budget(16 * BIG, Duration::from_secs(30));
    let alice = [0x22_u8; 16];

    let held = bytes.acquire(16 * BIG).await;

    let mut cx = Context::from_waker(Waker::noop());
    // Box::pin owns the future: dropping it cancels the wait and drops the
    // already-charged share lease with it.
    let mut waiting = Box::pin(request.admit_for(alice, BIG));
    assert!(
        waiting.as_mut().poll(&mut cx).is_pending(),
        "the charge must park on the full global gate"
    );
    // Cancel: the lease drops with the future; the account is restored.
    drop(waiting);

    drop(held);
    let mut admitted = Box::pin(request.admit_for(alice, BIG));
    let Poll::Ready(Ok(Some(guard))) = admitted.as_mut().poll(&mut cx) else {
        panic!("the released budget must admit the account immediately");
    };
    assert_eq!(bytes.used(), BIG);
    drop(guard);
    assert_eq!(bytes.used(), 0);
}

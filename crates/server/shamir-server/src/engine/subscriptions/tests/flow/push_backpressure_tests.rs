use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_connect::common::push_envelope::PushKind as CommonPushKind;
use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::shamir_db::{ChangelogDeliveryGate, ChangelogReceiver};
use shamir_db::ShamirDb;
use shamir_query_types::subscription_wire::{
    decode_push, encode_push, PushKind as ConnectPushKind, SubscriptionPush,
};
use shamir_tunables::instance_defaults::SLOW_CONSUMER_THRESHOLD;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::byte_budget::ByteBudget;
use crate::subscriptions::push::{
    encode_outer_frame, push_end, push_required, push_required_gated, slow_consumer_frame,
    try_push_event,
};

struct RejectingSink {
    reject_first: usize,
    reject_seq: Option<u64>,
    always_reject: bool,
    calls: AtomicUsize,
    attempts: mpsc::Sender<(SubscriptionPush, bool)>,
}

impl PushSink for RejectingSink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).expect("valid numeric push envelope");
        let calls = &self.calls;
        let attempts = &self.attempts;
        let mut retained = Some(envelope);
        Ok(Box::new(move || {
            let call = calls.fetch_add(1, Ordering::Relaxed);
            let envelope = retained.as_ref().ok_or(PushRejected)?.clone();
            let rejected = self.always_reject
                || call < self.reject_first
                || (envelope.kind != ConnectPushKind::SlowConsumer
                    && self.reject_seq == Some(envelope.seq));
            attempts
                .try_send((envelope, !rejected))
                .expect("bounded attempt recorder has room for the retry budget");
            if rejected {
                // The clone above was only the rejected OBSERVATION; the
                // retained envelope stays for the retry.
                Err(PushRejected)
            } else {
                retained.take().ok_or(PushRejected)?;
                Ok(())
            }
        }))
    }
}

fn numeric_frame(envelope: &SubscriptionPush) -> Vec<u8> {
    encode_push(envelope).expect("encode numeric push envelope")
}

fn sink(
    reject_first: usize,
    reject_seq: Option<u64>,
    always_reject: bool,
) -> (Arc<dyn PushSink>, mpsc::Receiver<(SubscriptionPush, bool)>) {
    let (attempts, receiver) = mpsc::channel(512);
    let push = Arc::new(RejectingSink {
        reject_first,
        reject_seq,
        always_reject,
        calls: AtomicUsize::new(0),
        attempts,
    });
    (push, receiver)
}

fn drain(receiver: &mut mpsc::Receiver<(SubscriptionPush, bool)>) -> Vec<(SubscriptionPush, bool)> {
    let mut attempts = Vec::new();
    while let Ok(attempt) = receiver.try_recv() {
        attempts.push(attempt);
    }
    attempts
}

// Red with the old skip-and-continue policy: the first event is never accepted.
#[tokio::test(start_paused = true)]
async fn transient_rejection_delivers_once_in_order_with_contiguous_seq() {
    let (push, mut receiver) = sink(3, None, false);
    let seq = AtomicU64::new(0);
    let start = Instant::now();
    assert!(try_push_event(&push, 7, &seq, b"first").await);
    assert!(try_push_event(&push, 7, &seq, b"second").await);
    let attempts = drain(&mut receiver);
    assert_eq!(attempts.len(), 5);
    assert!(attempts[..3].iter().all(|(frame, accepted)| {
        !accepted && frame.seq == 0 && frame.data.as_deref() == Some(b"first".as_slice())
    }));
    let accepted: Vec<_> = attempts
        .into_iter()
        .filter_map(|(frame, accepted)| accepted.then_some(frame))
        .collect();
    assert_eq!(accepted.len(), 2);
    assert_eq!(accepted[0].kind, ConnectPushKind::Event);
    assert_eq!(accepted[0].sub, 7);
    assert_eq!(accepted[0].seq, 0);
    assert_eq!(accepted[0].data.as_deref(), Some(b"first".as_slice()));
    assert_eq!(accepted[1].seq, 1);
    assert_eq!(accepted[1].data.as_deref(), Some(b"second".as_slice()));
    assert_eq!(seq.load(Ordering::Relaxed), 2);
    assert_eq!(start.elapsed(), Duration::from_millis(15));
}

// Red before bounded retry: one rejection returns true, allowing a later event.
#[tokio::test(start_paused = true)]
async fn permanent_rejection_is_terminal_and_attempts_slow_consumer() {
    let (push, mut receiver) = sink(0, None, true);
    let seq = AtomicU64::new(0);
    let start = Instant::now();
    if try_push_event(&push, 7, &seq, b"blocked").await {
        try_push_event(&push, 7, &seq, b"later").await;
        panic!("rejected required event must terminate delivery");
    }
    let attempts = drain(&mut receiver);
    assert_eq!(attempts.len(), SLOW_CONSUMER_THRESHOLD as usize + 1);
    for (frame, accepted) in &attempts[..SLOW_CONSUMER_THRESHOLD as usize] {
        assert!(!accepted);
        assert_eq!(frame.kind, ConnectPushKind::Event);
        assert_eq!(frame.seq, 0);
        assert_eq!(frame.data.as_deref(), Some(b"blocked".as_slice()));
    }
    let (terminal, accepted) = attempts.last().expect("slow consumer attempt");
    assert!(!accepted);
    assert_eq!(terminal.kind, ConnectPushKind::SlowConsumer);
    assert_eq!(terminal.sub, 7);
    assert_eq!(terminal.seq, 0);
    assert_eq!(terminal.data, None);
    assert_eq!(terminal.gap_at, None);
    assert_eq!(start.elapsed(), Duration::from_millis(495));
}

// The old threshold path consumes a sequence even when SlowConsumer is rejected.
#[tokio::test(start_paused = true)]
async fn rejected_event_and_terminal_notification_do_not_advance_seq() {
    let (push, mut receiver) = sink(0, None, true);
    let seq = AtomicU64::new(42);
    assert!(!try_push_event(&push, 7, &seq, b"blocked").await);
    assert_eq!(seq.load(Ordering::Relaxed), 42);
    assert!(drain(&mut receiver)
        .iter()
        .all(|(frame, accepted)| frame.seq == 42 && !accepted));
}

// Red with the former single try_push control sites: Ready/Gap are lost.
#[tokio::test(start_paused = true)]
async fn ready_and_both_gap_shapes_retry_without_consuming_rejected_seq() {
    for (kind, gap_at) in [
        (ConnectPushKind::Ready, None),
        (ConnectPushKind::Gap, Some(19)),
        (ConnectPushKind::Gap, None),
    ] {
        let (push, mut receiver) = sink(2, None, false);
        let seq = AtomicU64::new(4);
        let envelope = SubscriptionPush {
            kind,
            sub: 7,
            seq: 4,
            data: None,
            gap_at,
        };
        let frame = numeric_frame(&envelope);
        assert!(push_required(&push, 7, &seq, frame).await);
        let attempts = drain(&mut receiver);
        assert_eq!(attempts.len(), 3);
        assert_eq!(attempts[0], (envelope.clone(), false));
        assert_eq!(attempts[1], (envelope.clone(), false));
        assert_eq!(attempts[2], (envelope.clone(), true));
        assert_eq!(seq.load(Ordering::Relaxed), 5);
        assert!(try_push_event(&push, 7, &seq, b"next").await);
        assert_eq!(drain(&mut receiver)[0].0.seq, 5);

        let (blocked_push, mut blocked_receiver) = sink(0, None, true);
        let blocked_seq = AtomicU64::new(4);
        assert!(!push_required(&blocked_push, 7, &blocked_seq, numeric_frame(&envelope)).await);
        assert_eq!(blocked_seq.load(Ordering::Relaxed), 4);
        let attempts = drain(&mut blocked_receiver);
        assert_eq!(attempts.len(), SLOW_CONSUMER_THRESHOLD as usize + 1);
        assert!(attempts[..SLOW_CONSUMER_THRESHOLD as usize]
            .iter()
            .all(|(frame, accepted)| frame == &envelope && !accepted));
        assert_eq!(
            attempts.last().expect("terminal attempt").0.kind,
            ConnectPushKind::SlowConsumer,
        );
    }
}

// Mirrors the bridge's per-change return-on-false call pattern without a DB fixture.
// Red with skip-and-continue: the third change is delivered after losing the second.
#[tokio::test(start_paused = true)]
async fn second_change_rejection_stops_before_third_change() {
    let (push, mut receiver) = sink(0, Some(1), false);
    let seq = AtomicU64::new(0);
    let mut continued = true;
    for data in [
        b"first".as_slice(),
        b"second".as_slice(),
        b"third".as_slice(),
    ] {
        if !try_push_event(&push, 7, &seq, data).await {
            continued = false;
            break;
        }
    }
    assert!(!continued);
    let attempts = drain(&mut receiver);
    assert_eq!(attempts.len(), SLOW_CONSUMER_THRESHOLD as usize + 2);
    assert_eq!(attempts[0].0.data.as_deref(), Some(b"first".as_slice()));
    assert!(attempts[0].1);
    for (frame, accepted) in &attempts[1..=SLOW_CONSUMER_THRESHOLD as usize] {
        assert!(!accepted);
        assert_eq!(frame.seq, 1);
        assert_eq!(frame.data.as_deref(), Some(b"second".as_slice()));
    }
    let (terminal, accepted) = attempts.last().expect("slow consumer attempt");
    assert!(*accepted);
    assert_eq!(terminal.kind, ConnectPushKind::SlowConsumer);
    assert_eq!(terminal.seq, 1);
    assert_eq!(seq.load(Ordering::Relaxed), 2);
    assert!(attempts
        .iter()
        .all(|(frame, _)| frame.data.as_deref() != Some(b"third".as_slice())));
}

/// A budget-backed sink shaped like the real one: prepare reserves
/// `4 + frame.len()` under a session key, a rejected attempt keeps the
/// SAME reservation, and acceptance drops it. Accepting SlowConsumer
/// frames records the ledger observed at the moment of acceptance. When
/// `reject_all` is set only EVENT frames are refused; terminal control
/// frames stay accepted so the slow-consumer path is observable.
struct BudgetSink {
    budget: ByteBudget,
    session: [u8; 32],
    reject_all: bool,
    calls: AtomicUsize,
    terminal_ledger: Mutex<Vec<usize>>,
    /// Every kind offered to `prepare_push`, refused ones included.
    prepared: Mutex<Vec<ConnectPushKind>>,
}

impl BudgetSink {
    fn sink(self) -> (Arc<dyn PushSink>, Arc<Self>) {
        let arc = Arc::new(self);
        (arc.clone(), arc)
    }
}

impl PushSink for BudgetSink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).expect("valid numeric push envelope");
        self.prepared
            .lock()
            .expect("prepared kinds")
            .push(envelope.kind);
        let charge = 4 + frame.len();
        let guard = self
            .budget
            .try_acquire_for_session(self.session, charge)
            .ok_or(PushRejected)?;
        let kind = envelope.kind;
        let calls = &self.calls;
        let terminal_ledger = &self.terminal_ledger;
        let mut retained = Some((frame, guard));
        Ok(Box::new(move || {
            let (_frame, guard) = retained.take().ok_or(PushRejected)?;
            calls.fetch_add(1, Ordering::Relaxed);
            if self.reject_all && kind == ConnectPushKind::Event {
                retained = Some((_frame, guard));
                return Err(PushRejected);
            }
            if kind == ConnectPushKind::SlowConsumer {
                let observed = self.budget.used();
                terminal_ledger
                    .lock()
                    .expect("terminal ledger")
                    .push(observed);
            }
            drop(guard);
            Ok(())
        }))
    }
}

async fn gated_fixture(
    budget: ByteBudget,
    session: [u8; 32],
    reject_all: bool,
) -> (
    ChangelogDeliveryGate,
    ChangelogReceiver,
    (Arc<dyn PushSink>, Arc<BudgetSink>),
    ByteBudget,
) {
    let db = ShamirDb::init_memory().await.expect("init db");
    db.create_db("test_db").await.expect("create_db");
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .expect("add_repo");
    // The receiver MUST stay alive: dropping it closes the delivery gate.
    let rx = db
        .subscribe_changelog("test_db", "main")
        .await
        .expect("subscribe")
        .expect("changelog receiver");
    let gate = rx.delivery_gate();
    let sink = BudgetSink {
        budget: budget.clone(),
        session,
        reject_all,
        calls: AtomicUsize::new(0),
        terminal_ledger: Mutex::new(Vec::new()),
        prepared: Mutex::new(Vec::new()),
    }
    .sink();
    (gate, rx, sink, budget)
}

// A prepare-time refusal (the session's share is spent) ends delivery at once:
// no queue attempt runs and nothing but the independent control guard stays
// charged. The paused clock proves immediacy. The end of the subscription then
// waits for the share and arrives when the control guard is gone.
#[tokio::test(start_paused = true)]
async fn full_share_prepare_refusal_ends_at_once_and_the_end_waits_for_the_share() {
    let frame = encode_outer_frame(CommonPushKind::Event, 1, 0, Some(b"payload"), None)
        .expect("encode event");
    let f = 4 + frame.len();
    let session = [0x8Du8; 32];
    // The strict share is half the cap even from an empty ledger.
    let budget = ByteBudget::new(Some(2 * f));
    let (gate, _rx, (push, sink), budget) = gated_fixture(budget, session, false).await;

    // Positive control: from an empty ledger exactly one frame fits the share.
    let control = budget
        .try_acquire_for_session(session, f)
        .expect("the empty ledger admits one frame of share");
    assert_eq!(budget.used(), f);

    let seq = AtomicU64::new(0);
    let slow = AtomicBool::new(false);
    let start = Instant::now();
    assert!(!push_required_gated(&gate, &push, 1, &seq, &slow, frame).await);
    assert_eq!(
        start.elapsed(),
        Duration::from_millis(0),
        "a refused prepare must not retry: no attempt loop may run"
    );
    assert!(slow.load(Ordering::Relaxed));
    assert_eq!(seq.load(Ordering::Relaxed), 0);

    let mut end = Box::pin(push_end(&push, 1, &seq, slow_consumer_frame(1, &seq)));
    tokio::select! {
        biased;
        () = &mut end => panic!("the end was taken without a share"),
        () = std::future::ready(()) => {}
    }
    assert_eq!(
        *sink.prepared.lock().expect("prepared kinds"),
        [ConnectPushKind::Event, ConnectPushKind::SlowConsumer],
    );
    assert_eq!(
        sink.calls.load(Ordering::Relaxed),
        0,
        "no queue attempt runs after a refused prepare"
    );
    assert_eq!(
        budget.used(),
        f,
        "the held control guard is unchanged; the refusals left nothing"
    );

    drop(control);
    end.await;
    assert_eq!(
        sink.prepared.lock().expect("prepared kinds").last(),
        Some(&ConnectPushKind::Closed)
    );
    assert_eq!(seq.load(Ordering::Relaxed), 2, "the reason, then `closed`");
    assert_eq!(sink.calls.load(Ordering::Relaxed), 2);
    assert_eq!(budget.used(), 0);
}

// Every retry hits the sink with the SAME retained reservation; on give-up
// the reservation is released BEFORE the terminal frame reserves, so the
// accepted SlowConsumer frame observes only its own charge in the ledger.
#[tokio::test(start_paused = true)]
async fn exhausted_retries_release_the_share_before_the_slow_consumer_frame() {
    let frame = encode_outer_frame(CommonPushKind::Event, 1, 0, Some(b"payload"), None)
        .expect("encode event");
    let f = 4 + frame.len();
    let session = [0x8Eu8; 32];
    let budget = ByteBudget::new(Some(4 * f));
    let (gate, _rx, (push, sink), budget) = gated_fixture(budget, session, true).await;

    let seq = AtomicU64::new(0);
    let slow = AtomicBool::new(false);
    assert!(!push_required_gated(&gate, &push, 1, &seq, &slow, frame).await);
    assert!(slow.load(Ordering::Relaxed));
    assert_eq!(
        sink.calls.load(Ordering::Relaxed),
        SLOW_CONSUMER_THRESHOLD as usize,
        "every retry hit the sink"
    );
    assert_eq!(budget.used(), 0, "giving up released the reservation");
    push_end(&push, 1, &seq, slow_consumer_frame(1, &seq)).await;
    // Independently encode the terminal frame the helper will build: its
    // charge is the terminal framing's own size, not the event's.
    let terminal = encode_outer_frame(CommonPushKind::SlowConsumer, 1, 0, None, None)
        .expect("encode slow consumer");
    let terminal_charge = 4 + terminal.len();
    assert_eq!(
        sink.terminal_ledger
            .lock()
            .expect("terminal ledger")
            .as_slice(),
        &[terminal_charge],
        "the accepted terminal frame saw only its own charge: the \
         exhausted reservation was released before the terminal send",
    );
    assert_eq!(
        budget.used(),
        0,
        "the terminal acceptance released its guard"
    );
    assert_eq!(
        seq.load(Ordering::Relaxed),
        2,
        "only the reason and `closed` advanced"
    );
}

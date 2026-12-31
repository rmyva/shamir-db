//! `server_metrics` over a collection that has no HTTP endpoint.

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use shamir_query_builder::wire::admin::server_metrics;
use shamir_query_types::admin::observe::{
    MetricKind, MetricValue, ServerMetricsReply, ServerMetricsReq,
};
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::support::{ask, ask_within, handler, refusal};
use crate::db_handler::{ServerReads, ShamirDbHandler};
use crate::observability::{spawn_metrics_only, ActivityMetricsSnapshot, ObservabilityState};

/// A handler over the metrics of a server with 13 running requests. They are
/// not collected yet.
async fn over_metrics() -> (ShamirDbHandler, Arc<ObservabilityState>) {
    let state = ObservabilityState::new();
    state.set_activity_source(Arc::new(|| ActivityMetricsSnapshot {
        requests: 13,
        ..Default::default()
    }));
    let reads = ServerReads {
        metrics: Some(Arc::clone(&state)),
        ..ServerReads::default()
    };
    (handler(reads).await, state)
}

fn asked(prefix: &str, limit: Option<u32>) -> ServerMetricsReq {
    ServerMetricsReq {
        name_prefix: Some(prefix.into()),
        limit,
    }
}

fn page_of(reply: DbResponse) -> ServerMetricsReply {
    match reply {
        DbResponse::ServerMetrics(reply) => reply,
        other => panic!("samples were expected, not {other:?}"),
    }
}

async fn page(handler: &ShamirDbHandler, request: ServerMetricsReq) -> ServerMetricsReply {
    page_of(ask(handler, server_metrics(request)).await)
}

#[tokio::test]
async fn the_samples_are_those_of_this_server_at_this_moment() {
    let (handler, state) = over_metrics().await;
    let owner = spawn_metrics_only(Arc::clone(&state), None, None).expect("the collection");
    let page_of_one = page(&handler, asked("shamir_active_requests", None)).await;
    let [sample] = page_of_one.samples.as_slice() else {
        panic!("one sample was expected: {page_of_one:?}");
    };
    assert_eq!(sample.name, "shamir_active_requests");
    assert_eq!(sample.kind, MetricKind::Gauge);
    assert_eq!(sample.value, Some(MetricValue::Gauge(13.0)));
    assert_eq!((page_of_one.total, page_of_one.truncated), (1, false));

    let two = page(&handler, asked("shamir_active_", Some(2))).await;
    assert_eq!((two.samples.len(), two.total, two.truncated), (2, 4, true));
    let all = page(&handler, ServerMetricsReq::default()).await;
    assert_eq!(all.samples.len() as u64, all.total);
    assert!(all.total > 4 && !all.truncated);
    assert!(all.samples.is_sorted_by(|one, next| one.name <= next.name));
    assert!(owner.shutdown().await);
}

/// The first ones by name stay, and the reply says how many there are.
#[tokio::test]
async fn a_reply_without_room_has_fewer_samples_and_says_so() {
    let (handler, state) = over_metrics().await;
    let owner = spawn_metrics_only(Arc::clone(&state), None, None).expect("the collection");
    let whole = page(&handler, asked("shamir_", None)).await;
    assert!(!whole.truncated, "{} samples", whole.total);
    let request = server_metrics(asked("shamir_", None));
    let cut = page_of(ask_within(&handler, request, 1000).await);
    assert!(cut.truncated);
    assert!(cut.total >= whole.total);
    assert!((1..whole.samples.len()).contains(&cut.samples.len()));
    assert_eq!(cut.samples[0].name, whole.samples[0].name);
    assert!(owner.shutdown().await);
}

/// While the server starts and stops nothing is collected: the client may ask
/// again.
#[tokio::test]
async fn without_a_running_collection_the_server_is_busy() {
    let (handler, state) = over_metrics().await;
    let request = || server_metrics(ServerMetricsReq::default());
    assert_eq!(
        refusal(&handler, request()).await,
        WireFaultCode::ServerBusy
    );
    let owner = spawn_metrics_only(Arc::clone(&state), None, None).expect("the collection");
    state.mark_ready();
    assert!(matches!(
        ask(&handler, request()).await,
        DbResponse::ServerMetrics(_)
    ));
    assert!(owner.shutdown().await);
    assert_eq!(
        refusal(&handler, request()).await,
        WireFaultCode::ServerBusy
    );
}

/// Another library of the process was first with its recorder: this server has
/// no metrics, however often the client asks.
#[tokio::test]
async fn a_foreign_recorder_leaves_nothing_to_read() {
    metrics::set_global_recorder(metrics::NoopRecorder).expect("the first recorder");
    let (handler, state) = over_metrics().await;
    let refused = spawn_metrics_only(Arc::clone(&state), None, None);
    assert!(refused.is_err(), "the recorder is taken");
    let request = || server_metrics(ServerMetricsReq::default());
    assert_eq!(
        refusal(&handler, request()).await,
        WireFaultCode::ServerBusy,
        "the server is starting"
    );
    state.mark_ready();
    assert_eq!(
        refusal(&handler, request()).await,
        WireFaultCode::UnsupportedOperation
    );
}

/// The text of the metrics is written off the worker, and it goes on when the
/// client is gone: until it ends it counts as a running read, also for shutdown.
#[tokio::test]
async fn a_request_that_is_given_up_keeps_its_place_until_the_work_ends() {
    let state = ObservabilityState::new();
    let (started, running) = oneshot::channel();
    let (end, ended) = mpsc::channel::<()>();
    let started = Mutex::new(Some(started));
    let ended = Mutex::new(ended);
    // The source is asked in the middle of the writing.
    state.set_activity_source(Arc::new(move || {
        if let Some(started) = started.lock().expect("started").take() {
            let _ = started.send(());
        }
        let _ = ended.lock().expect("ended").recv();
        ActivityMetricsSnapshot::default()
    }));
    let owner = spawn_metrics_only(Arc::clone(&state), None, None).expect("the collection");
    let reads = ServerReads {
        metrics: Some(state),
        ..ServerReads::default()
    };
    let places = Arc::clone(&reads.memory_places);
    let all = places.available_permits();
    let handler = handler(reads).await;
    let mut read = Box::pin(ask(&handler, server_metrics(ServerMetricsReq::default())));
    tokio::select! {
        reply = &mut read => panic!("the text is not written yet: {reply:?}"),
        started = running => started.expect("the text is being written"),
    }
    drop(read);
    assert_eq!(places.available_permits(), all - 1);
    assert_eq!(handler.background_jobs.live(), 1);

    end.send(()).expect("the text is being written");
    let hang_guard = Instant::now() + Duration::from_secs(60);
    let settled = handler.background_jobs.settle(hang_guard);
    settled.await.expect("the text is written");
    assert_eq!(places.available_permits(), all);
    assert!(owner.shutdown().await);
}

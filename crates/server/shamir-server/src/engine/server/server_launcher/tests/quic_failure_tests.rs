use super::{ListenerHealth, QuicFailures};
use metrics_exporter_prometheus::PrometheusBuilder;
use std::sync::Arc;

/// Three recorded QUIC endpoint failures flip the listener health to not
/// ready; a restored endpoint flips it back and the counter keeps its
/// total. Regression test for the rebind health reporting of #2623.
#[test]
fn quic_failures_flip_listener_health_and_count_in_metric() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let mut failures = QuicFailures {
        health: Arc::new(ListenerHealth::default()),
        count: 0,
        down: false,
    };
    metrics::with_local_recorder(&recorder, || {
        assert!(failures.health.all_up());
        failures.failed();
        failures.failed();
        assert!(failures.health.all_up());
        failures.failed();
        assert!(!failures.health.all_up());
        failures.restored();
        assert!(failures.health.all_up());
    });
    assert!(handle
        .render()
        .lines()
        .any(|line| line == "shamir_listener_failures_total{transport=\"quic\"} 3"));
}

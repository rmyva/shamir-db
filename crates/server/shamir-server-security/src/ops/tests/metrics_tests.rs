use crate::observability::{spawn_metrics_only, ActivityMetricsSnapshot, ObservabilityState};
use crate::ops::{
    read_metrics, read_metrics_from_exposition, read_metrics_from_handle, MetricKind, MetricValue,
};
use metrics_exporter_prometheus::PrometheusBuilder;
use std::sync::Arc;

#[test]
fn one_handle_drives_typed_and_prometheus_views() {
    let recorder = PrometheusBuilder::new()
        .set_quantiles(&[0.5, 0.9])
        .expect("quantiles")
        .build_recorder();
    let handle = recorder.handle();
    metrics::with_local_recorder(&recorder, || {
        metrics::counter!("ops_metric_counter_total", "area" => "security").increment(3);
        metrics::gauge!("ops_metric_gauge", "area" => "security").set(2.5);
        metrics::histogram!("ops_metric_latency_seconds", "area" => "security").record(0.25);
    });
    let rendered = handle.render();
    let samples = read_metrics_from_handle(&handle, "ops_metric_", 20)
        .expect("typed page")
        .samples;
    assert_eq!(samples.len(), 3);
    assert!(samples.iter().any(|sample| {
        sample.name == "ops_metric_counter_total"
            && sample.kind == MetricKind::Counter
            && sample.value == Some(MetricValue::Counter(3))
    }));
    assert!(samples.iter().any(|sample| {
        sample.name == "ops_metric_gauge"
            && sample.kind == MetricKind::Gauge
            && sample.value == Some(MetricValue::Gauge(2.5))
    }));
    let summary = samples
        .iter()
        .find(|sample| sample.name == "ops_metric_latency_seconds")
        .expect("histogram summary");
    assert_eq!(summary.kind, MetricKind::Summary);
    assert_eq!(summary.count, Some(1));
    assert_eq!(summary.sum, Some(0.25));
    let exposition_count = rendered
        .lines()
        .filter(|line| !line.starts_with('#') && line.starts_with("ops_metric_"))
        .count();
    let typed_count = samples
        .iter()
        .map(|sample| match sample.kind {
            MetricKind::Histogram => {
                sample.buckets.len()
                    + usize::from(sample.sum.is_some())
                    + usize::from(sample.count.is_some())
            }
            MetricKind::Summary => {
                sample.quantiles.len()
                    + usize::from(sample.sum.is_some())
                    + usize::from(sample.count.is_some())
            }
            MetricKind::Counter | MetricKind::Gauge => usize::from(sample.value.is_some()),
        })
        .sum::<usize>();
    assert_eq!(typed_count, exposition_count);
}

#[test]
fn histogram_has_cumulative_buckets_sum_and_count() {
    let recorder = PrometheusBuilder::new()
        .set_buckets(&[0.5, 1.0, 2.0])
        .expect("buckets")
        .build_recorder();
    let handle = recorder.handle();
    metrics::with_local_recorder(&recorder, || {
        metrics::histogram!("ops_metric_histogram", "source" => "test").record(0.75);
        metrics::histogram!("ops_metric_histogram", "source" => "test").record(1.5);
    });
    let rendered = handle.render();
    let samples = read_metrics_from_handle(&handle, "ops_metric_histogram", 1)
        .expect("typed page")
        .samples;
    let histogram = &samples[0];
    assert_eq!(histogram.kind, MetricKind::Histogram);
    assert_eq!(histogram.count, Some(2));
    assert_eq!(histogram.sum, Some(2.25));
    assert_eq!(histogram.buckets.len(), 4);
    assert_eq!(histogram.buckets.last().map(|bucket| bucket.count), Some(2));
    assert_eq!(
        rendered
            .lines()
            .filter(|line| line.starts_with("ops_metric_histogram_bucket{"))
            .count(),
        histogram.buckets.len()
    );
}

#[test]
fn prefix_and_zero_limit_bound_results() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    metrics::with_local_recorder(&recorder, || {
        metrics::gauge!("ops_metric_a").set(1.0);
        metrics::gauge!("ops_metric_b").set(2.0);
        metrics::gauge!("other_metric").set(3.0);
    });
    let none = read_metrics_from_handle(&handle, "ops_metric_", 0).expect("zero limit");
    assert!(none.samples.is_empty());
    assert_eq!((none.total, none.truncated), (2, true));
    let page = read_metrics_from_handle(&handle, "ops_metric_", 1).expect("bounded page");
    assert_eq!(page.samples.len(), 1);
    assert_eq!(page.samples[0].name, "ops_metric_a");
    assert_eq!((page.total, page.truncated), (2, true));
    let all = read_metrics_from_handle(&handle, "ops_metric_", 2).expect("whole page");
    assert_eq!((all.samples.len(), all.total, all.truncated), (2, 2, false));
}

/// The recorder prints families and series in another order at every render.
#[test]
fn a_limit_cuts_the_same_samples_whatever_the_order_of_the_text() {
    let family = |name: &str, labels: &[&str]| {
        let series: String = labels
            .iter()
            .map(|label| format!("{name}{{l=\"{label}\"}} 1\n"))
            .collect();
        format!("# TYPE {name} gauge\n{series}")
    };
    let one = family("a", &["1", "2"]) + &family("b", &["1", "2"]) + &family("c", &["1"]);
    let other = family("c", &["1"]) + &family("b", &["2", "1"]) + &family("a", &["2", "1"]);
    for limit in 0..=5 {
        let first = read_metrics_from_exposition(&one, "", limit).expect("one order");
        let second = read_metrics_from_exposition(&other, "", limit).expect("other order");
        assert_eq!(first, second);
        assert_eq!(first.samples.len(), limit);
        assert_eq!((first.total, first.truncated), (5, limit < 5));
    }
}

#[test]
fn exact_counter_integer_and_regression_are_handled() {
    let parsed = read_metrics_from_exposition(
        "# TYPE exact_counter counter\nexact_counter 18446744073709551615\n",
        "exact_",
        5,
    )
    .expect("exact integer")
    .samples;
    assert_eq!(parsed[0].value, Some(MetricValue::Counter(u64::MAX)));
    let regression = read_metrics_from_exposition(
        "# TYPE exact_counter counter\nexact_counter 4\nexact_counter 3\n",
        "exact_",
        5,
    );
    assert!(regression.is_err());
}

#[test]
fn summary_preserves_quantiles() {
    let parsed = read_metrics_from_exposition(
        "# TYPE ops_latency summary\nops_latency{quantile=\"0.5\",route=\"/a\"} 1.25\nops_latency_sum{route=\"/a\"} 1.25\nops_latency_count{route=\"/a\"} 1\n",
        "ops_",
        5,
    )
    .expect("summary")
    .samples;
    assert_eq!(parsed[0].kind, MetricKind::Summary);
    assert_eq!(parsed[0].quantiles.len(), 1);
    assert_eq!(parsed[0].count, Some(1));
}

#[test]
fn family_type_wins_even_when_count_arrives_first() {
    let page = read_metrics_from_exposition("# TYPE latency summary\nlatency_count 2\nlatency_sum 3\n# TYPE job_count counter\njob_count 17\n", "", 2).expect("page").samples;
    assert_eq!(page[0].name, "job_count");
    assert_eq!(page[0].kind, MetricKind::Counter);
    assert_eq!(page[0].value, Some(MetricValue::Counter(17)));
    assert_eq!(page[1].kind, MetricKind::Summary);
    assert_eq!(page[1].count, Some(2));
}

#[tokio::test]
async fn metrics_without_http_include_registered_and_live_series() {
    let state = ObservabilityState::new();
    state.set_activity_source(Arc::new(|| ActivityMetricsSnapshot {
        requests: 13,
        ..Default::default()
    }));
    let owner = spawn_metrics_only(state.clone(), None, None).expect("metrics");
    assert!(spawn_metrics_only(state.clone(), None, None).is_err());
    let page = read_metrics(&state, "shamir_active_requests", 1)
        .await
        .expect("live");
    assert_eq!(page.samples[0].value, Some(MetricValue::Gauge(13.0)));
    let bounded = read_metrics(&state, "shamir_active_", 2)
        .await
        .expect("bounded");
    assert_eq!((bounded.samples.len(), bounded.total), (2, 4));
    let registered = read_metrics(&state, "shamir_degraded_indexes_total", 1)
        .await
        .expect("registered");
    assert_eq!((registered.samples.len(), registered.truncated), (1, false));
    assert!(owner.shutdown().await);
    for limit in [0, 1] {
        assert!(read_metrics(&state, "", limit).await.is_err());
    }
}

#[test]
fn malformed_type_and_label_refuse() {
    assert!(read_metrics_from_exposition("# TYPE ops_x invalid\n", "ops_", 4).is_err());
    assert!(read_metrics_from_exposition("ops_x{bad} 1\n", "ops_", 4).is_err());
}

//! `server_metrics`: the metrics of the server as typed samples.

use serde::{Deserialize, Serialize};

/// `server_metrics` request: the current samples, sorted by name and labels.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerMetricsReq {
    /// How the name of a metric begins, at most
    /// [`MAX_FILTER_BYTES`](super::MAX_FILTER_BYTES); absent means every metric.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_prefix: Option<String>,
    /// Most samples in the reply: [`Self::DEFAULT_LIMIT`] when absent. A number
    /// above [`Self::MAX_LIMIT`] counts as that one, 0 is refused with
    /// `invalid_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl ServerMetricsReq {
    /// There is no continuation, so it leaves room for all metrics of a server.
    pub const DEFAULT_LIMIT: u32 = 1000;
    pub const MAX_LIMIT: u32 = 10_000;
}

/// What a metric counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
    Summary,
}

/// The number of a counter or of a gauge.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricValue {
    Counter(u64),
    /// It may be infinite or not a number.
    Gauge(f64),
}

/// One label of a sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricLabel {
    pub name: String,
    pub value: String,
}

/// One bucket of a histogram.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetricBucket {
    /// Largest value that belongs to it; absent for the last bucket, which has
    /// no bound (`+Inf` in the text format).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_bound: Option<f64>,
    /// Values up to that bound, those of the smaller buckets included.
    pub count: u64,
}

/// One quantile of a summary.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetricQuantile {
    /// From 0 to 1.
    pub quantile: f64,
    pub value: f64,
}

/// One metric with one set of labels. A counter and a gauge have a `value`, a
/// histogram has `buckets`, a summary `quantiles`, and both of them `sum` and
/// `count`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    pub name: String,
    pub labels: Vec<MetricLabel>,
    pub kind: MetricKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<MetricValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buckets: Vec<MetricBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quantiles: Vec<MetricQuantile>,
}

/// `server_metrics` reply.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerMetricsReply {
    /// Sorted by name and labels, so the same limit gives the same series.
    pub samples: Vec<MetricSample>,
    /// Samples that match, also those beyond the limit.
    pub total: u64,
    /// The reply was cut; ask with a longer prefix or a larger limit.
    pub truncated: bool,
}

//! `server_metrics` request and reply DTOs.

use crate::wire::codec::{serialize_indexed, WireCodec};
use serde::{Deserialize, Serialize, Serializer};

/// Prometheus metric sample kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WireCodec)]
#[wire_codec(crate = "crate")]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
    Summary,
    Untyped,
}

/// One label on a Prometheus metric sample.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricLabel {
    pub name: String,
    pub value: String,
}

impl Serialize for MetricLabel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            name: &'a str,
            value: &'a str,
        }
        serialize_indexed(
            &Wire {
                name: &self.name,
                value: &self.value,
            },
            serializer,
        )
    }
}

/// One cumulative histogram bucket. `upper_bound: None` represents `+Inf`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricBucket {
    #[serde(default)]
    pub upper_bound: Option<f64>,
    pub cumulative_count: u64,
}

impl Serialize for MetricBucket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            upper_bound: Option<&'a f64>,
            cumulative_count: &'a u64,
        }
        serialize_indexed(
            &Wire {
                upper_bound: self.upper_bound.as_ref(),
                cumulative_count: &self.cumulative_count,
            },
            serializer,
        )
    }
}

/// One typed sample from the server's shared metrics registry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricSample {
    pub name: String,
    pub labels: Vec<MetricLabel>,
    pub value: f64,
    pub kind: MetricKind,
    #[serde(default)]
    pub histogram_buckets: Vec<MetricBucket>,
}

impl Serialize for MetricSample {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            name: &'a str,
            labels: &'a Vec<MetricLabel>,
            value: &'a f64,
            kind: &'a MetricKind,
            #[serde(skip_serializing_if = "Option::is_none")]
            histogram_buckets: Option<&'a Vec<MetricBucket>>,
        }
        serialize_indexed(
            &Wire {
                name: &self.name,
                labels: &self.labels,
                value: &self.value,
                kind: &self.kind,
                histogram_buckets: (!self.histogram_buckets.is_empty())
                    .then_some(&self.histogram_buckets),
            },
            serializer,
        )
    }
}

/// Filters and page controls for `server_metrics`. The server defaults `limit`
/// to 100 and caps each request at 1000 samples.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerMetricsReq {
    #[serde(default)]
    pub name_prefix: Option<String>,
    /// Requested page size; server default is 100, with a maximum of 1000.
    #[serde(default)]
    pub limit: Option<u32>,
}

impl Serialize for ServerMetricsReq {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            name_prefix: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            limit: Option<&'a u32>,
        }
        serialize_indexed(
            &Wire {
                name_prefix: self.name_prefix.as_deref(),
                limit: self.limit.as_ref(),
            },
            serializer,
        )
    }
}

/// Page returned by `server_metrics`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerMetricsReply {
    pub samples: Vec<MetricSample>,
    /// True when matching samples exceeded the requested or server limit.
    pub truncated: bool,
}

impl Serialize for ServerMetricsReply {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            samples: &'a Vec<MetricSample>,
            truncated: &'a bool,
        }
        serialize_indexed(
            &Wire {
                samples: &self.samples,
                truncated: &self.truncated,
            },
            serializer,
        )
    }
}

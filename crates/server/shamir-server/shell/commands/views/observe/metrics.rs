//! `metrics`: the current metrics of the server.

use serde_json::{json, Map, Value};
use shamir_query_types::admin::observe::{
    MetricSample, MetricValue, ServerMetricsReply, ServerMetricsReq,
};
use shamir_types::types::value::QueryValue;

use super::work::{plan, ObserveWork};
use crate::shell::commands::manage::{Plan, Refusal};
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// The samples of `/metrics`, also while that endpoint is off.
#[derive(clap::Args)]
pub(in crate::shell) struct MetricsCli {
    /// How the name of a metric begins; without it all of them.
    pub(super) prefix: Option<String>,
    #[arg(long, value_name = "N")]
    pub(super) limit: Option<u32>,
}

impl MetricsCli {
    pub(in crate::shell) const ID: &'static str = "metrics";

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let limit = self.limit;
        let request = ServerMetricsReq {
            name_prefix: self.prefix,
            limit,
        };
        plan(
            Self::ID,
            "ServerMetrics",
            limit,
            ObserveWork::Metrics(request),
        )
    }
}

pub(super) async fn read(
    client: &SessionClient,
    db: &str,
    request: ServerMetricsReq,
) -> Result<Value, ShellError> {
    let reply = client
        .sdk()
        .server_metrics(db, request)
        .await
        .map_err(request_error)?;
    project(&reply)
}

pub(super) fn project(reply: &ServerMetricsReply) -> Result<Value, ShellError> {
    let samples = reply
        .samples
        .iter()
        .map(row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({
        "samples": samples,
        "samples_returned": reply.samples.len().to_string(),
        "total": reply.total.to_string(),
        "truncated": reply.truncated,
    }))
}

/// Only the members that the kind of the sample has.
fn row(sample: &MetricSample) -> Result<Value, ShellError> {
    let mut out = Map::new();
    out.insert("name".into(), json!(output::sanitize(&sample.name)));
    out.insert("kind".into(), output::serialized(&sample.kind)?);
    let labels: Map<String, Value> = sample
        .labels
        .iter()
        .map(|label| {
            let value = json!(output::sanitize(&label.value));
            (output::sanitize(&label.name), value)
        })
        .collect();
    if !labels.is_empty() {
        out.insert("labels".into(), Value::Object(labels));
    }
    match sample.value {
        Some(MetricValue::Counter(count)) => {
            out.insert("value".into(), json!(count.to_string()));
        }
        Some(MetricValue::Gauge(number)) => {
            out.insert("value".into(), float(number)?);
        }
        None => {}
    }
    if let Some(sum) = sample.sum {
        out.insert("sum".into(), float(sum)?);
    }
    if let Some(count) = sample.count {
        out.insert("count".into(), json!(count.to_string()));
    }
    if !sample.buckets.is_empty() {
        let buckets = sample
            .buckets
            .iter()
            .map(|bucket| {
                Ok(json!({
                    "upper_bound": float(bucket.upper_bound.unwrap_or(f64::INFINITY))?,
                    "count": bucket.count.to_string(),
                }))
            })
            .collect::<Result<Vec<_>, ShellError>>()?;
        out.insert("buckets".into(), Value::Array(buckets));
    }
    if !sample.quantiles.is_empty() {
        let quantiles = sample
            .quantiles
            .iter()
            .map(|quantile| {
                Ok(json!({
                    "quantile": float(quantile.quantile)?,
                    "value": float(quantile.value)?,
                }))
            })
            .collect::<Result<Vec<_>, ShellError>>()?;
        out.insert("quantiles".into(), Value::Array(quantiles));
    }
    Ok(Value::Object(out))
}

/// JSON has no number for infinity and NaN; the shell tags them.
fn float(number: f64) -> Result<Value, ShellError> {
    output::value(&QueryValue::F64(number))
}

//! Typed, prefix-bounded view over a Prometheus recorder handle.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use thiserror::Error;

const MAX_SAMPLE_LIMIT: usize = 10_000;
static PROCESS_HANDLE: OnceLock<Result<PrometheusHandle, String>> = OnceLock::new();

/// Instrument kind registered in `metrics`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
    Summary,
}

/// Exact scalar representation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MetricValue {
    Counter(u64),
    Gauge(f64),
}

/// One histogram bucket.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricBucket {
    pub upper_bound: f64,
    pub count: u64,
}

/// One summary quantile.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricQuantile {
    pub quantile: f64,
    pub value: f64,
}

/// Typed sample group: histogram and summary components stay together.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricSample {
    pub name: String,
    pub labels: Vec<(String, String)>,
    pub kind: MetricKind,
    pub value: Option<MetricValue>,
    pub buckets: Vec<MetricBucket>,
    pub sum: Option<f64>,
    pub count: Option<u64>,
    pub quantiles: Vec<MetricQuantile>,
}

/// The first samples by name and labels, and how many there are.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricPage {
    pub samples: Vec<MetricSample>,
    /// Samples that match the prefix, also those beyond the limit.
    pub total: usize,
    /// The limit has cut the answer.
    pub truncated: bool,
}

/// Fail-closed metrics-reader refusals.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum MetricReadError {
    #[error("metrics recorder could not be installed: {0}")]
    RecorderInstall(String),
    #[error("metrics unavailable or shutting down")]
    Unavailable,
    #[error("malformed Prometheus sample")]
    MalformedSample,
    #[error("malformed Prometheus TYPE declaration")]
    MalformedType,
}

/// Install the process recorder without creating an HTTP listener.
/// The handle is also used by observability `/metrics`.
pub fn install_metrics_recorder() -> Result<PrometheusHandle, MetricReadError> {
    PROCESS_HANDLE
        .get_or_init(|| {
            let recorder = PrometheusBuilder::new().build_recorder();
            let handle = recorder.handle();
            metrics::set_global_recorder(recorder)
                .map_err(|error| format!("global recorder already set: {error:?}"))?;
            Ok(handle)
        })
        .as_ref()
        .cloned()
        .map_err(|error| MetricReadError::RecorderInstall(error.clone()))
}

/// Handle retained by this crate's recorder initializer.
pub fn installed_metrics_handle() -> Option<PrometheusHandle> {
    PROCESS_HANDLE
        .get()
        .and_then(|result| result.as_ref().ok().cloned())
}

/// Sample the same live sources as this server's HTTP handler.
pub async fn read_metrics(
    state: &crate::observability::ObservabilityState,
    prefix: &str,
    limit: usize,
) -> Result<MetricPage, MetricReadError> {
    read_metrics_in(state, prefix, limit, ()).await
}

/// [`read_metrics`] of a caller that limits its reads: `place` is dropped when
/// the work has ended, also when the caller has stopped waiting before.
pub async fn read_metrics_in(
    state: &crate::observability::ObservabilityState,
    prefix: &str,
    limit: usize,
    place: impl Send + 'static,
) -> Result<MetricPage, MetricReadError> {
    let render = state
        .metrics_rendering()
        .await
        .ok_or(MetricReadError::Unavailable)?;
    let prefix = prefix.to_owned();
    // The text of a large server takes longer than a worker may be held.
    tokio::task::spawn_blocking(move || {
        let _place = place;
        read_metrics_from_exposition(&render(), &prefix, limit)
    })
    .await
    .map_err(|_| MetricReadError::Unavailable)?
}

/// Read recorder-only series, without per-server scrape sources.
pub fn read_metrics_from_handle(
    handle: &PrometheusHandle,
    prefix: &str,
    limit: usize,
) -> Result<MetricPage, MetricReadError> {
    read_metrics_from_exposition(&handle.render(), prefix, limit)
}

/// Parse a Prometheus exposition payload into typed samples. The recorder
/// prints its series in no fixed order, so all of them are sorted before the
/// limit cuts: the same limit gives the same series.
pub fn read_metrics_from_exposition(
    exposition: &str,
    prefix: &str,
    limit: usize,
) -> Result<MetricPage, MetricReadError> {
    let mut kinds = BTreeMap::new();
    for line in exposition
        .lines()
        .filter(|line| line.starts_with("# TYPE "))
    {
        let rest = line
            .strip_prefix("# TYPE ")
            .ok_or(MetricReadError::MalformedType)?;
        let mut fields = rest.split_whitespace();
        let name = fields.next().ok_or(MetricReadError::MalformedType)?;
        let kind = match fields.next() {
            Some("counter") => MetricKind::Counter,
            Some("gauge") | Some("untyped") => MetricKind::Gauge,
            Some("histogram") => MetricKind::Histogram,
            Some("summary") => MetricKind::Summary,
            _ => return Err(MetricReadError::MalformedType),
        };
        if fields.next().is_some() {
            return Err(MetricReadError::MalformedType);
        }
        kinds.insert(name.to_owned(), kind);
    }

    let mut samples: BTreeMap<(String, Labels), MetricSample> = BTreeMap::new();
    for line in exposition
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let (raw_name, raw_labels, raw_value) = parse_sample_line(line)?;
        let raw_kind = kinds.get(&raw_name).copied().unwrap_or(MetricKind::Gauge);
        let (name, labels, component) = normalize_sample(raw_name, raw_labels, raw_kind, &kinds)?;
        if !name.starts_with(prefix) {
            continue;
        }
        let kind = kinds.get(&name).copied().unwrap_or(MetricKind::Gauge);
        let key = (name.clone(), labels.clone());
        let sample = samples.entry(key).or_insert_with(|| MetricSample {
            name,
            labels,
            kind,
            value: None,
            buckets: Vec::new(),
            sum: None,
            count: None,
            quantiles: Vec::new(),
        });
        match component {
            MetricComponent::Value(MetricKind::Counter) => {
                let count = parse_count(raw_value)?;
                if matches!(sample.value, Some(MetricValue::Counter(previous)) if previous > count)
                {
                    return Err(MetricReadError::MalformedSample);
                }
                sample.value = Some(MetricValue::Counter(count));
            }
            MetricComponent::Value(_) => {
                sample.value = Some(MetricValue::Gauge(
                    parse_number(raw_value).ok_or(MetricReadError::MalformedSample)?,
                ));
            }
            MetricComponent::Bucket(bound) => sample.buckets.push(MetricBucket {
                upper_bound: bound,
                count: parse_count(raw_value)?,
            }),
            MetricComponent::Sum => {
                sample.sum = Some(parse_number(raw_value).ok_or(MetricReadError::MalformedSample)?);
            }
            MetricComponent::Count => sample.count = Some(parse_count(raw_value)?),
            MetricComponent::Quantile(quantile) => sample.quantiles.push(MetricQuantile {
                quantile,
                value: parse_number(raw_value).ok_or(MetricReadError::MalformedSample)?,
            }),
        }
    }
    let total = samples.len();
    let mut output = samples
        .into_values()
        .take(limit.min(MAX_SAMPLE_LIMIT))
        .collect::<Vec<_>>();
    for sample in &mut output {
        sample
            .buckets
            .sort_by(|left, right| left.upper_bound.total_cmp(&right.upper_bound));
        sample
            .quantiles
            .sort_by(|left, right| left.quantile.total_cmp(&right.quantile));
    }
    Ok(MetricPage {
        truncated: output.len() < total,
        samples: output,
        total,
    })
}

#[derive(Clone, Copy)]
enum MetricComponent {
    Value(MetricKind),
    Bucket(f64),
    Sum,
    Count,
    Quantile(f64),
}

type Labels = Vec<(String, String)>;

fn normalize_sample(
    raw_name: String,
    mut labels: Labels,
    raw_kind: MetricKind,
    kinds: &BTreeMap<String, MetricKind>,
) -> Result<(String, Labels, MetricComponent), MetricReadError> {
    if kinds.contains_key(&raw_name) && matches!(raw_kind, MetricKind::Counter | MetricKind::Gauge)
    {
        return Ok((raw_name, labels, MetricComponent::Value(raw_kind)));
    }
    if let Some(base) = raw_name.strip_suffix("_bucket") {
        if kinds.get(base) == Some(&MetricKind::Histogram) {
            let bound = labels
                .iter()
                .find(|(key, _)| key == "le")
                .and_then(|(_, value)| parse_number(value))
                .ok_or(MetricReadError::MalformedSample)?;
            labels.retain(|(key, _)| key != "le");
            return Ok((base.to_owned(), labels, MetricComponent::Bucket(bound)));
        }
    }
    if let Some(base) = raw_name.strip_suffix("_sum") {
        if kinds
            .get(base)
            .is_some_and(|kind| *kind == MetricKind::Histogram || *kind == MetricKind::Summary)
        {
            labels.retain(|(key, _)| key != "quantile");
            return Ok((base.to_owned(), labels, MetricComponent::Sum));
        }
    }
    if let Some(base) = raw_name.strip_suffix("_count") {
        if kinds
            .get(base)
            .is_some_and(|kind| *kind == MetricKind::Histogram || *kind == MetricKind::Summary)
        {
            labels.retain(|(key, _)| key != "quantile");
            return Ok((base.to_owned(), labels, MetricComponent::Count));
        }
    }
    if raw_kind == MetricKind::Summary {
        let quantile = labels
            .iter()
            .find(|(key, _)| key == "quantile")
            .and_then(|(_, value)| parse_number(value))
            .ok_or(MetricReadError::MalformedSample)?;
        labels.retain(|(key, _)| key != "quantile");
        return Ok((raw_name, labels, MetricComponent::Quantile(quantile)));
    }
    Ok((raw_name, labels, MetricComponent::Value(raw_kind)))
}

fn parse_sample_line(line: &str) -> Result<(String, Labels, &str), MetricReadError> {
    let (name, labels, rest) = if let Some(start) = line.find('{') {
        let end = find_labels_end(line, start).ok_or(MetricReadError::MalformedSample)?;
        let labels = parse_labels(&line[start + 1..end])?;
        (&line[..start], labels, line[end + 1..].trim_start())
    } else {
        let (name, rest) = line
            .split_once(char::is_whitespace)
            .ok_or(MetricReadError::MalformedSample)?;
        (name, Vec::new(), rest.trim_start())
    };
    let mut fields = rest.split_whitespace();
    let value = fields.next().ok_or(MetricReadError::MalformedSample)?;
    if fields.next().is_some() {
        return Err(MetricReadError::MalformedSample);
    }
    Ok((name.to_owned(), labels, value))
}

fn find_labels_end(line: &str, start: usize) -> Option<usize> {
    let mut quoted = false;
    let mut escaped = false;
    for (offset, character) in line[start + 1..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '}' if !quoted => return Some(start + 1 + offset),
            _ => {}
        }
    }
    None
}

fn parse_labels(input: &str) -> Result<Labels, MetricReadError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let mut labels = Vec::new();
    let mut cursor = 0usize;
    while cursor < input.len() {
        let equals = input[cursor..]
            .find('=')
            .map(|offset| cursor + offset)
            .ok_or(MetricReadError::MalformedSample)?;
        let key = input[cursor..equals].trim();
        if key.is_empty() {
            return Err(MetricReadError::MalformedSample);
        }
        let rest = input[equals + 1..].trim_start();
        let rest_offset = input.len() - rest.len();
        if !rest.starts_with('"') {
            return Err(MetricReadError::MalformedSample);
        }
        let mut value = String::new();
        let mut escaped = false;
        let mut closing = None;
        for (offset, character) in rest[1..].char_indices() {
            if escaped {
                value.push(match character {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => other,
                });
                escaped = false;
                continue;
            }
            match character {
                '\\' => escaped = true,
                '"' => {
                    closing = Some(offset + 2);
                    break;
                }
                other => value.push(other),
            }
        }
        cursor = rest_offset + closing.ok_or(MetricReadError::MalformedSample)?;
        labels.push((key.to_owned(), value));
        if cursor == input.len() {
            break;
        }
        if input.as_bytes().get(cursor) != Some(&b',') {
            return Err(MetricReadError::MalformedSample);
        }
        cursor += 1;
    }
    labels.sort();
    Ok(labels)
}

fn parse_number(value: &str) -> Option<f64> {
    match value {
        "+Inf" | "Inf" => Some(f64::INFINITY),
        "-Inf" => Some(f64::NEG_INFINITY),
        "NaN" => Some(f64::NAN),
        _ => value.parse().ok(),
    }
}

fn parse_count(value: &str) -> Result<u64, MetricReadError> {
    value
        .parse::<u64>()
        .map_err(|_| MetricReadError::MalformedSample)
}

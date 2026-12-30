//! `server_metrics`: the samples of `/metrics` as typed values, with or without
//! the HTTP endpoint.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use shamir_query_types::admin::observe::{
    MetricBucket, MetricKind, MetricLabel, MetricQuantile, MetricSample, MetricValue,
    ServerMetricsReply, ServerMetricsReq,
};
use shamir_query_types::wire::DbResponse;
use shamir_server_security::background::JobKind;
use shamir_server_security::ops::{
    installed_metrics_handle, read_metrics_in, MetricKind as Kind, MetricReadError,
    MetricSample as Sample, MetricValue as Value,
};

use super::request::{check_filters, failed, limit, reply_len, Answer, Room};
use crate::db_handler::activity::server_busy_response;
use crate::db_handler::{db_error_response, ShamirDbHandler};
use crate::observability::ObservabilityState;

impl ShamirDbHandler {
    pub(super) async fn read_metrics(&self, request: &ServerMetricsReq, room: Room) -> Answer {
        let samples = limit(
            request.limit,
            ServerMetricsReq::DEFAULT_LIMIT,
            ServerMetricsReq::MAX_LIMIT,
        )?;
        check_filters([&request.name_prefix])?;
        let prefix = request.name_prefix.as_deref().unwrap_or_default();
        let Some(state) = &self.server_reads.metrics else {
            return Err(unsupported());
        };
        let (cancel, deadline) = (Arc::clone(&room.cancel), room.deadline);
        let places = &self.server_reads.memory_places;
        self.in_turn(places, &cancel, deadline, |place| async move {
            let Some(job) = self.background_jobs.try_start(JobKind::ServerRead) else {
                return Err(Box::new(server_busy_response()));
            };
            let page = read_metrics_in(state, prefix, samples, (place, job))
                .await
                .map_err(|error| refusal(state, error))?;
            let mut reply = ServerMetricsReply {
                samples: page.samples.into_iter().map(sample).collect(),
                total: page.total as u64,
                truncated: page.truncated,
            };
            let kept = room.keep(reply_len(&reply), &reply.samples);
            if kept < reply.samples.len() {
                reply.samples.truncate(kept);
                reply.truncated = true;
            }
            room.reserve(reply_len(&reply))?;
            Ok(DbResponse::ServerMetrics(reply))
        })
        .await
    }
}

fn unsupported() -> Box<DbResponse> {
    Box::new(db_error_response(
        "not_supported",
        "server_metrics needs the metrics of a launched server",
    ))
}

fn refusal(state: &ObservabilityState, error: MetricReadError) -> Box<DbResponse> {
    match error {
        // Another library of the process owns the metrics: there never are any.
        MetricReadError::Unavailable
            if state.ready.load(Ordering::Acquire) && installed_metrics_handle().is_none() =>
        {
            unsupported()
        }
        // The server is starting or stopping.
        MetricReadError::Unavailable => Box::new(server_busy_response()),
        error => failed(error),
    }
}

fn sample(sample: Sample) -> MetricSample {
    MetricSample {
        name: sample.name,
        labels: sample
            .labels
            .into_iter()
            .map(|(name, value)| MetricLabel { name, value })
            .collect(),
        kind: match sample.kind {
            Kind::Counter => MetricKind::Counter,
            Kind::Gauge => MetricKind::Gauge,
            Kind::Histogram => MetricKind::Histogram,
            Kind::Summary => MetricKind::Summary,
        },
        value: sample.value.map(|value| match value {
            Value::Counter(count) => MetricValue::Counter(count),
            Value::Gauge(number) => MetricValue::Gauge(number),
        }),
        buckets: sample
            .buckets
            .into_iter()
            .map(|bucket| MetricBucket {
                upper_bound: (bucket.upper_bound != f64::INFINITY).then_some(bucket.upper_bound),
                count: bucket.count,
            })
            .collect(),
        sum: sample.sum,
        count: sample.count,
        quantiles: sample
            .quantiles
            .into_iter()
            .map(|quantile| MetricQuantile {
                quantile: quantile.quantile,
                value: quantile.value,
            })
            .collect(),
    }
}

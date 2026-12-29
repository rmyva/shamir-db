//! Index/interner exporter (R4a PR-4): renders the scrape-time
//! [`IndexMetricsSnapshot`] into the `shamir_index_*` / `shamir_interner_*` /
//! `shamir_export_tables_*` families, next to the PR-2 query exporter.
//! Also renders the process-wide `shamir_interner_process_*` budget family.

use std::borrow::Borrow;

use shamir_db::engine::repo::instance::support::metrics::{
    index_metrics_snapshot, IndexMetricKind, IndexMetricsSnapshot,
};
use shamir_types::core::interner::{process_interner_budget, ProcessBudgetUsage};

use super::record_read_cache_metrics;

pub(crate) fn register_index_interner_metrics() {
    for (base, what) in [
        ("shamir_index_build_seconds", "first-time index build"),
        ("shamir_index_rebuild_seconds", "index rebuild"),
    ] {
        metrics::describe_gauge!(
            format!("{base}_bucket"),
            metrics::Unit::Count,
            format!("Cumulative {what} observations by kind and upper bound")
        );
        metrics::describe_counter!(
            format!("{base}_count"),
            metrics::Unit::Count,
            format!("{what} observations by kind")
        );
        metrics::describe_gauge!(
            format!("{base}_sum"),
            metrics::Unit::Seconds,
            format!("Sum of {what} durations in seconds by kind")
        );
    }
    metrics::describe_gauge!(
        "shamir_interner_names",
        metrics::Unit::Count,
        "Field-name interner size (Interner::len())"
    );
    metrics::describe_gauge!(
        "shamir_interner_repo_names",
        metrics::Unit::Count,
        "Distinct field names charged to the repository quota"
    );
    metrics::describe_gauge!(
        "shamir_interner_repo_logical_bytes",
        metrics::Unit::Bytes,
        "UTF-8 field-name bytes charged to the repository quota"
    );
    metrics::describe_gauge!(
        "shamir_interner_repo_max_names",
        metrics::Unit::Count,
        "Effective repository limit on admitted field names"
    );
    metrics::describe_gauge!(
        "shamir_interner_repo_max_bytes",
        metrics::Unit::Bytes,
        "Effective repository limit on logical field-name bytes"
    );
    metrics::describe_gauge!(
        "shamir_interner_high_water",
        metrics::Unit::Count,
        "Persisted interner id high-water mark"
    );
    metrics::describe_gauge!(
        "shamir_export_tables_truncated",
        metrics::Unit::Count,
        "1 when index rows were folded into the (other) row"
    );
    metrics::describe_gauge!(
        "shamir_export_tables_skipped",
        metrics::Unit::Count,
        "Tables without index samples: not opened yet, or sampling failed"
    );
    metrics::describe_gauge!(
        "shamir_export_tables_known",
        metrics::Unit::Count,
        "Number of catalogue tables known at scrape (before sampling)"
    );
    metrics::describe_gauge!(
        "shamir_interner_process_names",
        metrics::Unit::Count,
        "Process-wide admitted field-name count across all interners"
    );
    metrics::describe_gauge!(
        "shamir_interner_process_logical_bytes",
        metrics::Unit::Bytes,
        "Process-wide admitted logical UTF-8 name bytes across all interners"
    );
    metrics::describe_gauge!(
        "shamir_interner_process_resident_bytes",
        metrics::Unit::Bytes,
        "Estimated process-wide resident bytes for admitted field names (telemetry only)"
    );
    metrics::describe_gauge!(
        "shamir_interner_process_max_names",
        metrics::Unit::Count,
        "Configured process-wide interner limit on admitted distinct names"
    );
    metrics::describe_gauge!(
        "shamir_interner_process_max_bytes",
        metrics::Unit::Bytes,
        "Configured process-wide interner limit on admitted logical name bytes"
    );
    metrics::describe_counter!(
        "shamir_interner_process_rejected_total",
        metrics::Unit::Count,
        "Process-wide interner admissions rejected by the dictionary budget"
    );
    metrics::gauge!("shamir_interner_process_names").set(0.0);
    metrics::gauge!("shamir_interner_process_logical_bytes").set(0.0);
    metrics::gauge!("shamir_interner_process_resident_bytes").set(0.0);
    metrics::gauge!("shamir_interner_process_max_names").set(0.0);
    metrics::gauge!("shamir_interner_process_max_bytes").set(0.0);
    metrics::counter!("shamir_interner_process_rejected_total").increment(0);
}

/// Walk the open-repository registry and record one snapshot per repo.
/// Errors are skipped per-repository, as the gate/degraded-index poller
/// path does; closed repos/tables are invisible (open-registry only).
/// Returns the snapshots for [`with_index_entries`].
pub(crate) async fn sample_index_interner_metrics(
    db: &shamir_db::ShamirDb,
) -> Vec<(String, String, IndexMetricsSnapshot)> {
    let mut sampled = Vec::new();
    for db_name in db.list_dbs() {
        let Some(instance) = db.get_db(&db_name) else {
            continue;
        };
        for repo_name in instance.list_repos() {
            let Some(repo) = instance.get_repo(&repo_name) else {
                continue;
            };
            let Ok(snapshot) = index_metrics_snapshot(&repo).await else {
                continue;
            };
            record_index_interner_metrics(&db_name, &repo_name, &snapshot);
            sampled.push((db_name.clone(), repo_name, snapshot));
        }
    }
    sampled
}

/// Append the `shamir_index_entries` family of THIS scrape. Its label set
/// changes from scrape to scrape, and the shared recorder never forgets a
/// label set: a table that is gone or unreadable would keep its last value.
pub(crate) fn with_index_entries<D, R, S>(mut text: String, sampled: &[(D, R, S)]) -> String
where
    D: AsRef<str>,
    R: AsRef<str>,
    S: Borrow<IndexMetricsSnapshot>,
{
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(
        "# HELP shamir_index_entries Index entries by table and index \
         (capped cardinality; remainder in table=\"(other)\")\n\
         # TYPE shamir_index_entries gauge\n",
    );
    for (db, repo, snapshot) in sampled {
        let (db, repo) = (label_value(db.as_ref()), label_value(repo.as_ref()));
        let snapshot = snapshot.borrow();
        for row in &snapshot.entries {
            text.push_str(&format!(
                "shamir_index_entries{{db=\"{db}\",repo=\"{repo}\",table=\"{}\",index=\"{}\"}} {}\n",
                label_value(&row.table),
                label_value(&row.index),
                row.entries
            ));
        }
        text.push_str(&format!(
            "shamir_index_entries{{db=\"{db}\",repo=\"{repo}\",table=\"(other)\"}} {}\n",
            snapshot.entries_other
        ));
    }
    text
}

/// A label value in the Prometheus text format.
fn label_value(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

pub(crate) fn record_index_interner_metrics(db: &str, repo: &str, snapshot: &IndexMetricsSnapshot) {
    for (base, parts) in [
        ("shamir_index_build_seconds", &snapshot.build),
        ("shamir_index_rebuild_seconds", &snapshot.rebuild),
    ] {
        for (kind, histogram) in IndexMetricKind::ALL.iter().zip(parts) {
            if histogram.torn {
                continue;
            }
            let mut cumulative = 0_u64;
            for (bound, count) in histogram.bounds.iter().zip(&histogram.buckets) {
                cumulative = cumulative.saturating_add(*count);
                metrics::gauge!(
                    format!("{base}_bucket"),
                    "db" => db.to_owned(),
                    "repo" => repo.to_owned(),
                    "kind" => kind.label(),
                    "le" => (*bound as f64 / 1_000_000_000.0).to_string(),
                )
                .set(cumulative as f64);
            }
            if let Some(overflow) = histogram.buckets.get(histogram.bounds.len()) {
                cumulative = cumulative.saturating_add(*overflow);
            }
            metrics::gauge!(
                format!("{base}_bucket"),
                "db" => db.to_owned(),
                "repo" => repo.to_owned(),
                "kind" => kind.label(),
                "le" => "+Inf",
            )
            .set(cumulative as f64);
            metrics::counter!(
                format!("{base}_count"),
                "db" => db.to_owned(),
                "repo" => repo.to_owned(),
                "kind" => kind.label(),
            )
            .absolute(histogram.count);
            metrics::gauge!(
                format!("{base}_sum"),
                "db" => db.to_owned(),
                "repo" => repo.to_owned(),
                "kind" => kind.label(),
            )
            .set(histogram.sum as f64 / 1_000_000_000.0);
        }
    }

    metrics::gauge!("shamir_interner_names", "db" => db.to_owned(), "repo" => repo.to_owned())
        .set(snapshot.interner_names as f64);
    metrics::gauge!("shamir_interner_repo_names", "db" => db.to_owned(), "repo" => repo.to_owned())
        .set(snapshot.interner_repo_names as f64);
    metrics::gauge!(
        "shamir_interner_repo_logical_bytes",
        "db" => db.to_owned(),
        "repo" => repo.to_owned(),
    )
    .set(snapshot.interner_repo_logical_bytes as f64);
    metrics::gauge!(
        "shamir_interner_repo_max_names",
        "db" => db.to_owned(),
        "repo" => repo.to_owned(),
    )
    .set(snapshot.interner_repo_max_names as f64);
    metrics::gauge!(
        "shamir_interner_repo_max_bytes",
        "db" => db.to_owned(),
        "repo" => repo.to_owned(),
    )
    .set(snapshot.interner_repo_max_bytes as f64);
    metrics::gauge!(
        "shamir_interner_high_water",
        "db" => db.to_owned(),
        "repo" => repo.to_owned(),
    )
    .set(snapshot.interner_high_water as f64);
    metrics::gauge!(
        "shamir_export_tables_truncated",
        "db" => db.to_owned(),
        "repo" => repo.to_owned(),
    )
    .set(u8::from(snapshot.tables_truncated) as f64);
    metrics::gauge!("shamir_export_tables_known", "db" => db.to_owned(), "repo" => repo.to_owned())
        .set(snapshot.tables_known as f64);
    metrics::gauge!("shamir_export_tables_skipped", "db" => db.to_owned(), "repo" => repo.to_owned())
        .set(snapshot.tables_skipped as f64);
}

/// Values are read atomically from the process-global budgets at scrape time.
pub(crate) fn record_process_budget_metrics() {
    record_read_cache_metrics();
    record_process_budget_usage(&process_interner_budget().usage());
}

pub(crate) fn record_process_budget_usage(usage: &ProcessBudgetUsage) {
    metrics::gauge!("shamir_interner_process_names").set(usage.names as f64);
    metrics::gauge!("shamir_interner_process_logical_bytes").set(usage.logical_bytes as f64);
    metrics::gauge!("shamir_interner_process_resident_bytes").set(usage.resident_bytes as f64);
    metrics::gauge!("shamir_interner_process_max_names").set(usage.max_names as f64);
    metrics::gauge!("shamir_interner_process_max_bytes").set(usage.max_bytes as f64);
    metrics::counter!("shamir_interner_process_rejected_total").absolute(usage.rejections);
}

use std::collections::BTreeSet;

use std::rc::Rc;
use std::sync::Arc;

use metrics_exporter_prometheus::PrometheusBuilder;
use shamir_db::engine::repo::durability_policy::HistogramSnapshot;
use shamir_db::engine::repo::instance::support::metrics::{
    index_metrics_snapshot, EngineMetrics, EngineMetricsSnapshot, IndexEntryRow, IndexMetricKind,
    IndexMetricsSnapshot, QueryMetrics, QueryOp, ERROR_LABELS, INDEX_INDEXES_CAP, QUERY_OPS,
};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::{batch::Batch, ddl, write};
use shamir_query_types::read::{FieldId, ScopeTable};
use shamir_types::core::interner::{
    process_interner_budget, process_resident_bytes, Interner, ProcessInternerBudget,
    ProcessInternerQuota,
};

use super::super::export::engine::{record_engine_metrics, register_engine_metrics};
use super::super::export::index_interner::{
    record_index_interner_metrics, record_process_budget_metrics, record_process_budget_usage,
    register_index_interner_metrics, with_index_entries,
};

fn sample<'a>(rendered: &'a str, name: &str, labels: &[&str]) -> &'a str {
    rendered
        .lines()
        .find(|line| {
            let Some((metric, rest)) = line.split_once('{') else {
                return false;
            };
            metric == name && labels.iter().all(|label| rest.contains(label))
        })
        .unwrap_or_else(|| panic!("missing {name} with labels {labels:?}:\n{rendered}"))
}

fn unlabelled_sample<'a>(rendered: &'a str, name: &str) -> &'a str {
    rendered
        .lines()
        .find(|line| !line.starts_with('#') && line.split_whitespace().next() == Some(name))
        .unwrap_or_else(|| panic!("missing unlabelled {name}:\n{rendered}"))
}

fn assert_label_keys(line: &str, expected: &[&str]) {
    let labels = line
        .split_once('{')
        .expect("labelled series")
        .1
        .split_once('}')
        .expect("closed labels")
        .0;
    let actual: BTreeSet<_> = labels
        .split(',')
        .map(|label| label.split_once('=').expect("key=value label").0)
        .collect();
    let expected: BTreeSet<_> = expected.iter().copied().collect();
    assert_eq!(actual, expected, "unexpected labels: {line}");
}

#[test]
fn zero_touch_exposes_every_query_series_with_bounded_labels() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let snapshot = EngineMetrics::default().snapshot();
    metrics::with_local_recorder(&recorder, || {
        register_engine_metrics();
        record_engine_metrics("metrics_db", "metrics_repo", &snapshot);
    });
    let rendered = handle.render();
    let samples: Vec<_> = rendered
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .collect();
    assert_eq!(samples.len(), 5 * 22 + ERROR_LABELS.len() + 3, "{rendered}");

    for op in QUERY_OPS {
        let op_label = format!("op=\"{}\"", op.label());
        let labels = [
            "db=\"metrics_db\"",
            "repo=\"metrics_repo\"",
            op_label.as_str(),
        ];
        let buckets: Vec<_> = rendered
            .lines()
            .filter(|line| {
                line.starts_with("shamir_query_duration_seconds_bucket{")
                    && line.contains(&op_label)
            })
            .collect();
        assert_eq!(
            buckets.len(),
            20,
            "all 19 finite bounds and +Inf for {op_label}"
        );
        sample(
            &rendered,
            "shamir_query_duration_seconds_bucket",
            &[
                "db=\"metrics_db\"",
                "repo=\"metrics_repo\"",
                &op_label,
                "le=\"60\"",
            ],
        );
        for (metric, extra) in [
            ("shamir_query_duration_seconds_bucket", "le=\"+Inf\""),
            ("shamir_query_duration_seconds_count", "op="),
            ("shamir_query_duration_seconds_sum", "op="),
        ] {
            let mut required = labels.to_vec();
            required.push(extra);
            let line = sample(&rendered, metric, &required);
            let keys = if metric.ends_with("_bucket") {
                &["db", "repo", "op", "le"][..]
            } else {
                &["db", "repo", "op"][..]
            };
            assert_label_keys(line, keys);
        }
    }
    for code in ERROR_LABELS {
        let code_label = format!("code=\"{code}\"");
        assert_label_keys(
            sample(
                &rendered,
                "shamir_query_errors_total",
                &["db=\"metrics_db\"", "repo=\"metrics_repo\"", &code_label],
            ),
            &["db", "repo", "code"],
        );
    }
    for metric in [
        "shamir_query_rows_viewed_total",
        "shamir_query_rows_returned_total",
    ] {
        assert_label_keys(
            sample(
                &rendered,
                metric,
                &["db=\"metrics_db\"", "repo=\"metrics_repo\""],
            ),
            &["db", "repo"],
        );
    }
    let shapes = sample(
        &rendered,
        "shamir_shapes_tracked",
        &["db=\"metrics_db\"", "repo=\"metrics_repo\""],
    );
    assert_label_keys(shapes, &["db", "repo"]);
    assert!(
        shapes.ends_with(" 0"),
        "zero-touch registry tracks no shape rows: {shapes}"
    );
    for line in samples {
        assert!(
            !line.contains("table=") && !line.contains("function="),
            "{line}"
        );
    }
}

#[test]
fn observed_snapshots_are_absolute_seconds_and_torn_histograms_are_omitted() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let metrics = EngineMetrics::default();
    metrics.record_duration(QueryOp::Read, 125_000);
    metrics.record_duration(QueryOp::Read, 2_000_000);
    metrics.record_duration(QueryOp::Read, 61_000_000_000);
    metrics.record_duration(QueryOp::Write, 70_000_000);
    metrics.record_error(Some("version_conflict"));
    metrics.record_error(Some("not_in_allowlist"));
    metrics.record_rows(19, 7);
    let mut snapshot = metrics.snapshot();
    snapshot.shapes_tracked = 7;
    let mut torn: EngineMetricsSnapshot = EngineMetrics::default().snapshot();
    torn.durations[QueryOp::Read.index()].torn = true;

    metrics::with_local_recorder(&recorder, || {
        register_engine_metrics();
        record_engine_metrics("observed_db", "observed_repo", &snapshot);
        record_engine_metrics("observed_db", "observed_repo", &snapshot);
        record_engine_metrics("torn_only_db", "repo", &torn);
    });
    let rendered = handle.render();
    let count = sample(
        &rendered,
        "shamir_query_duration_seconds_count",
        &["db=\"observed_db\"", "op=\"read\""],
    );
    assert!(count.ends_with(" 3"), "absolute count: {count}");
    let sum = sample(
        &rendered,
        "shamir_query_duration_seconds_sum",
        &["db=\"observed_db\"", "op=\"read\""],
    );
    assert!(
        sum.ends_with(" 61.002125"),
        "ns converted to seconds: {sum}"
    );
    let write_count = sample(
        &rendered,
        "shamir_query_duration_seconds_count",
        &["db=\"observed_db\"", "op=\"write\""],
    );
    assert!(write_count.ends_with(" 1"), "write count: {write_count}");
    let write_sum = sample(
        &rendered,
        "shamir_query_duration_seconds_sum",
        &["db=\"observed_db\"", "op=\"write\""],
    );
    assert!(write_sum.ends_with(" 0.07"), "write duration: {write_sum}");
    let bucket = sample(
        &rendered,
        "shamir_query_duration_seconds_bucket",
        &["db=\"observed_db\"", "op=\"read\"", "le=\"0.00025\""],
    );
    assert!(bucket.ends_with(" 1"), "cumulative finite bucket: {bucket}");
    let last_finite = sample(
        &rendered,
        "shamir_query_duration_seconds_bucket",
        &["db=\"observed_db\"", "op=\"read\"", "le=\"60\""],
    );
    assert!(
        last_finite.ends_with(" 2"),
        "last finite bound includes observations through 60 s: {last_finite}"
    );
    let inf = sample(
        &rendered,
        "shamir_query_duration_seconds_bucket",
        &["db=\"observed_db\"", "op=\"read\"", "le=\"+Inf\""],
    );
    assert!(inf.ends_with(" 3"), "overflow-inclusive +Inf: {inf}");
    let other = sample(
        &rendered,
        "shamir_query_errors_total",
        &[
            "db=\"observed_db\"",
            "repo=\"observed_repo\"",
            "code=\"other\"",
        ],
    );
    assert!(
        other.ends_with(" 1"),
        "unknown code is allowlisted as other: {other}"
    );
    assert!(sample(
        &rendered,
        "shamir_query_errors_total",
        &[
            "db=\"observed_db\"",
            "repo=\"observed_repo\"",
            "code=\"version_conflict\"",
        ],
    )
    .ends_with(" 1"));
    assert!(sample(
        &rendered,
        "shamir_query_rows_viewed_total",
        &["db=\"observed_db\"", "repo=\"observed_repo\""],
    )
    .ends_with(" 19"));
    assert!(sample(
        &rendered,
        "shamir_query_rows_returned_total",
        &["db=\"observed_db\"", "repo=\"observed_repo\""],
    )
    .ends_with(" 7"));
    let shapes = sample(
        &rendered,
        "shamir_shapes_tracked",
        &["db=\"observed_db\"", "repo=\"observed_repo\""],
    );
    assert_label_keys(shapes, &["db", "repo"]);
    assert!(
        shapes.ends_with(" 7"),
        "tracked shape rows are exported as an absolute gauge: {shapes}"
    );
    assert!(!rendered.lines().any(|line| {
        line.contains("shamir_query_duration_seconds_")
            && line.contains("db=\"torn_only_db\"")
            && line.contains("op=\"read\"")
    }));
}

// Stand-in index bounds (nanoseconds): 100 µs + 1 ms + implicit overflow,
// mirroring the fsync test's exact-at-six-decimals shape.
const INDEX_BOUNDS: &[u64] = &[100_000, 1_000_000];

fn empty_histogram() -> HistogramSnapshot {
    HistogramSnapshot {
        bounds: INDEX_BOUNDS,
        buckets: vec![0, 0, 0],
        count: 0,
        sum: 0,
        torn: false,
    }
}

fn synthetic_snapshot() -> IndexMetricsSnapshot {
    let mut build = std::array::from_fn(|_| empty_histogram());
    build[IndexMetricKind::Regular.index()] = HistogramSnapshot {
        bounds: INDEX_BOUNDS,
        buckets: vec![1, 0, 2],
        count: 3,
        sum: 1_500_000,
        torn: false,
    };
    let mut rebuild = std::array::from_fn(|_| empty_histogram());
    rebuild[IndexMetricKind::Regular.index()].torn = true;
    IndexMetricsSnapshot {
        build,
        rebuild,
        entries: vec![IndexEntryRow {
            table: "users".to_owned(),
            index: "users_email_idx".to_owned(),
            kind: IndexMetricKind::Regular,
            entries: 42,
        }],
        entries_other: 7,
        interner_names: 11,
        interner_high_water: 13,
        tables_known: 65,
        tables_truncated: true,
        tables_skipped: 2,
        interner_repo_names: 12,
        interner_repo_logical_bytes: 2048,
        interner_repo_max_names: 15,
        interner_repo_max_bytes: 4096,
    }
}

#[test]
fn index_interner_export_renders_every_series_with_other_and_truncation() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let snapshot = synthetic_snapshot();
    metrics::with_local_recorder(&recorder, || {
        register_index_interner_metrics();
        record_index_interner_metrics("index_db", "index_repo", &snapshot);
    });
    let rendered = with_index_entries(handle.render(), &[("index_db", "index_repo", &snapshot)]);
    // The recorder never forgets labels, so this family must stay out of it.
    assert!(!handle.render().contains("shamir_index_entries"));
    // 15 build + 10 rebuild (one torn) series, 1 named and 1 (other) row,
    // 6 interner + 3 cardinality gauges, 6 zero-touch process budget series.
    let samples: Vec<_> = rendered
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .collect();
    assert_eq!(samples.len(), 42, "{rendered}");

    let entries = sample(
        &rendered,
        "shamir_index_entries",
        &[
            "db=\"index_db\"",
            "repo=\"index_repo\"",
            "table=\"users\"",
            "index=\"users_email_idx\"",
        ],
    );
    assert!(entries.ends_with(" 42"), "named row value: {entries}");
    let other = sample(
        &rendered,
        "shamir_index_entries",
        &[
            "db=\"index_db\"",
            "repo=\"index_repo\"",
            "table=\"(other)\"",
        ],
    );
    assert!(other.ends_with(" 7"), "aggregated (other) row: {other}");
    let truncated = sample(
        &rendered,
        "shamir_export_tables_truncated",
        &["db=\"index_db\"", "repo=\"index_repo\""],
    );
    assert!(truncated.ends_with(" 1"), "truncation flag: {truncated}");
    let known = sample(
        &rendered,
        "shamir_export_tables_known",
        &["db=\"index_db\"", "repo=\"index_repo\""],
    );
    assert_label_keys(known, &["db", "repo"]);
    assert!(known.ends_with(" 65"), "known tables: {known}");
    let skipped = sample(
        &rendered,
        "shamir_export_tables_skipped",
        &["db=\"index_db\"", "repo=\"index_repo\""],
    );
    assert_label_keys(skipped, &["db", "repo"]);
    assert!(skipped.ends_with(" 2"), "skipped tables: {skipped}");
    for (metric, expected) in [
        ("shamir_interner_repo_names", 12),
        ("shamir_interner_repo_logical_bytes", 2048),
        ("shamir_interner_repo_max_names", 15),
        ("shamir_interner_repo_max_bytes", 4096),
    ] {
        let line = sample(
            &rendered,
            metric,
            &["db=\"index_db\"", "repo=\"index_repo\""],
        );
        assert_label_keys(line, &["db", "repo"]);
        assert!(line.ends_with(&format!(" {expected}")), "{line}");
    }
    assert_eq!(
        unlabelled_sample(&rendered, "shamir_interner_process_names"),
        "shamir_interner_process_names 0"
    );
    let names = sample(
        &rendered,
        "shamir_interner_names",
        &["db=\"index_db\"", "repo=\"index_repo\""],
    );
    assert!(names.ends_with(" 11"), "interner names: {names}");
    let high_water = sample(
        &rendered,
        "shamir_interner_high_water",
        &["db=\"index_db\"", "repo=\"index_repo\""],
    );
    assert!(
        high_water.ends_with(" 13"),
        "interner high-water: {high_water}"
    );
    for kind in ["regular", "sorted", "fts"] {
        let kind_label = format!("kind=\"{kind}\"");
        for metric in [
            "shamir_index_build_seconds_bucket",
            "shamir_index_build_seconds_count",
            "shamir_index_build_seconds_sum",
            "shamir_index_rebuild_seconds_bucket",
            "shamir_index_rebuild_seconds_count",
            "shamir_index_rebuild_seconds_sum",
        ] {
            if kind == "regular" && metric.starts_with("shamir_index_rebuild_seconds_") {
                // The synthetic regular rebuild histogram is torn: omitted by design.
                continue;
            }
            sample(
                &rendered,
                metric,
                &["db=\"index_db\"", "repo=\"index_repo\"", &kind_label],
            );
        }
    }
}

#[test]
fn index_histograms_render_cumulative_buckets_count_and_seconds_sum() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let snapshot = synthetic_snapshot();
    metrics::with_local_recorder(&recorder, || {
        register_index_interner_metrics();
        // Recorded twice: the count counter must stay absolute.
        record_index_interner_metrics("index_db", "index_repo", &snapshot);
        record_index_interner_metrics("index_db", "index_repo", &snapshot);
    });
    let rendered = handle.render();
    let bucket = |le: &str| -> String {
        rendered
            .lines()
            .find(|line| {
                line.starts_with("shamir_index_build_seconds_bucket{")
                    && line.contains("kind=\"regular\"")
                    && line.contains(&format!("le=\"{le}\""))
            })
            .unwrap_or_else(|| panic!("missing build bucket le={le}: {rendered}"))
            .to_string()
    };
    assert!(bucket("0.0001").ends_with(" 1"), "first bucket: {rendered}");
    assert!(
        bucket("0.001").ends_with(" 1"),
        "empty middle bucket stays cumulative: {rendered}"
    );
    assert!(
        bucket("+Inf").ends_with(" 3"),
        "+Inf carries the overflow: {rendered}"
    );
    let count = sample(
        &rendered,
        "shamir_index_build_seconds_count",
        &["db=\"index_db\"", "repo=\"index_repo\"", "kind=\"regular\""],
    );
    assert!(count.ends_with(" 3"), "absolute count: {count}");
    let sum = sample(
        &rendered,
        "shamir_index_build_seconds_sum",
        &["db=\"index_db\"", "repo=\"index_repo\"", "kind=\"regular\""],
    );
    assert!(sum.ends_with(" 0.0015"), "ns sum in seconds: {sum}");
    assert!(
        !rendered
            .lines()
            .any(|line| line.starts_with("shamir_index_rebuild_seconds_")
                && line.contains("kind=\"regular\"")),
        "torn rebuild histogram is omitted: {rendered}"
    );
}

#[test]
fn index_entries_labels_are_exact() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let snapshot = synthetic_snapshot();
    metrics::with_local_recorder(&recorder, || {
        register_index_interner_metrics();
        record_index_interner_metrics("index_db", "index_repo", &snapshot);
    });
    let rendered = with_index_entries(handle.render(), &[("index_db", "index_repo", &snapshot)]);
    assert_label_keys(
        sample(
            &rendered,
            "shamir_index_entries",
            &["table=\"users\"", "index=\"users_email_idx\""],
        ),
        &["db", "repo", "table", "index"],
    );
    assert_label_keys(
        sample(&rendered, "shamir_index_entries", &["table=\"(other)\""]),
        &["db", "repo", "table"],
    );
    for metric in [
        "shamir_interner_names",
        "shamir_interner_high_water",
        "shamir_export_tables_truncated",
        "shamir_export_tables_known",
        "shamir_export_tables_skipped",
    ] {
        assert_label_keys(
            sample(&rendered, metric, &["db=\"index_db\""]),
            &["db", "repo"],
        );
    }
    let count_line = sample(
        &rendered,
        "shamir_index_build_seconds_count",
        &["kind=\"fts\""],
    );
    assert_label_keys(count_line, &["db", "repo", "kind"]);
}

// ---------------------------------------------------------------------------
// Value-vs-state tests (R4a PR-4 chunk 3): a real in-memory engine is booted,
// driven through the builder API only, and the scrape is asserted through the
// exporter path (index_metrics_snapshot -> record_index_interner_metrics)
// against a local Prometheus recorder — never by reading state structs.
// ---------------------------------------------------------------------------

/// Boot a real in-memory `ShamirDb` with a `testdb` database holding a
/// `main` repository (in-memory engine) that owns the given tables.
async fn boot_testdb(tables: Vec<TableConfig>) -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let mut repo_config = RepoConfig::new("main", BoxRepoFactory::in_memory());
    for table in tables {
        repo_config = repo_config.add_table(table);
    }
    db.add_repo(repo_config).await.unwrap();
    shamir
}

/// The live dictionary resolver and scope fence for `testdb`/`main`, built
/// the public way (`shamir-db/tests/rename_repo_e2e/scope_util.rs`): touch
/// the fields in the repo interner, mint the resolver from the touched ids,
/// and stamp the batch with the write-admission dictionary incarnation —
/// without the `ScopeTable` entry the engine refuses the op with
/// `unknown_repo_scope`.
async fn repo_scope(shamir: &ShamirDb, fields: &[&str]) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let db = shamir.get_db("testdb").expect("db exists");
    let repo = db.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("interner issued a zero id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    let scope = ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (Rc::new(dict), scope)
}

/// Run one builder batch against `testdb` and fail the test on error. The
/// touched `fields` lower through the repo's live dictionary and the batch
/// carries the repo's dictionary-incarnation scope fence.
async fn execute_batch(
    shamir: &ShamirDb,
    fields: &[&str],
    build: impl FnOnce(&mut Batch, &dyn FieldResolver),
) {
    let (resolver, scope) = repo_scope(shamir, fields).await;
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope]);
    build(&mut b, resolver.as_ref());
    shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("batch executes");
}

/// Scrape `testdb`/`main` through the exporter path: the real snapshot
/// builder + `record_index_interner_metrics` under a fresh local recorder.
async fn exporter_render(shamir: &ShamirDb) -> String {
    let instance = shamir.get_db("testdb").expect("db exists");
    let repo = instance.get_repo("main").expect("repo exists");
    let snapshot = index_metrics_snapshot(&repo).await.expect("snapshot");
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    metrics::with_local_recorder(&recorder, || {
        register_index_interner_metrics();
        record_index_interner_metrics("testdb", "main", &snapshot);
    });
    with_index_entries(handle.render(), &[("testdb", "main", &snapshot)])
}

fn numeric_suffix(line: &str) -> f64 {
    line.rsplit(' ')
        .next()
        .expect("sample carries a value")
        .parse()
        .expect("sample value is numeric")
}

/// Build an index on a real engine: exactly one completed build observation
/// must be exported as `shamir_index_build_seconds_count == 1` with a
/// positive wall-clock `_sum`.
#[tokio::test]
async fn index_build_exports_count_one_with_positive_sum() {
    let shamir = boot_testdb(vec![TableConfig::new("users")]).await;
    execute_batch(&shamir, &["email"], |b, scope| {
        let op = ddl::create_index("email_idx", "users")
            .field("email")
            .build(scope)
            .expect("create_index builder");
        b.create_index("idx", op);
    })
    .await;
    let rendered = exporter_render(&shamir).await;
    let count = sample(
        &rendered,
        "shamir_index_build_seconds_count",
        &["db=\"testdb\"", "repo=\"main\"", "kind=\"regular\""],
    );
    assert!(count.ends_with(" 1"), "exactly one build: {rendered}");
    let sum = sample(
        &rendered,
        "shamir_index_build_seconds_sum",
        &["db=\"testdb\"", "repo=\"main\"", "kind=\"regular\""],
    );
    assert!(
        numeric_suffix(sum) > 0.0,
        "build observed a positive duration: {sum}"
    );
}

/// Doctor repair drops and recreates the index: the rebuild histogram gains
/// its first observation while the build histogram stays at one.
#[tokio::test]
async fn repair_exports_one_rebuild_without_new_build() {
    let shamir = boot_testdb(vec![TableConfig::new("users")]).await;
    execute_batch(&shamir, &["email"], |b, scope| {
        let op = ddl::create_index("email_idx", "users")
            .field("email")
            .build(scope)
            .expect("create_index builder");
        b.create_index("idx", op);
    })
    .await;
    let table = shamir
        .get_table("testdb", "main", "users")
        .await
        .expect("table");
    table.repair().await.expect("repair");
    let rendered = exporter_render(&shamir).await;
    let rebuild = sample(
        &rendered,
        "shamir_index_rebuild_seconds_count",
        &["db=\"testdb\"", "repo=\"main\"", "kind=\"regular\""],
    );
    assert!(rebuild.ends_with(" 1"), "exactly one rebuild: {rendered}");
    let build = sample(
        &rendered,
        "shamir_index_build_seconds_count",
        &["db=\"testdb\"", "repo=\"main\"", "kind=\"regular\""],
    );
    assert!(build.ends_with(" 1"), "build count unchanged: {rendered}");
    let rebuild_sum = sample(
        &rendered,
        "shamir_index_rebuild_seconds_sum",
        &["db=\"testdb\"", "repo=\"main\"", "kind=\"regular\""],
    );
    assert!(
        numeric_suffix(rebuild_sum) > 0.0,
        "rebuild observed a positive duration: {rebuild_sum}"
    );
}

/// Five real rows: the live entry-count API surfaces as
/// `shamir_index_entries == 5` through the exporter path.
#[tokio::test]
async fn entries_gauge_equals_written_row_count() {
    let shamir = boot_testdb(vec![TableConfig::new("users")]).await;
    execute_batch(&shamir, &["email"], |b, scope| {
        let op = ddl::create_index("email_idx", "users")
            .field("email")
            .build(scope)
            .expect("create_index builder");
        b.create_index("idx", op);
    })
    .await;
    execute_batch(&shamir, &["email"], |b, scope| {
        for i in 0..5 {
            let doc = write::doc()
                .set("email", format!("u{i}@x"))
                .expect("doc field");
            let op = write::insert("users")
                .row(doc)
                .build(scope)
                .expect("insert builder");
            b.insert(format!("ins{i}"), op);
        }
    })
    .await;
    let rendered = exporter_render(&shamir).await;
    let entries = sample(
        &rendered,
        "shamir_index_entries",
        &[
            "db=\"testdb\"",
            "repo=\"main\"",
            "table=\"users\"",
            "index=\"email_idx\"",
        ],
    );
    assert!(entries.ends_with(" 5"), "five indexed rows: {rendered}");
}

#[tokio::test]
async fn cold_tables_are_skipped_without_opening() {
    let shamir = boot_testdb(vec![TableConfig::new("cold_a"), TableConfig::new("cold_b")]).await;
    execute_batch(&shamir, &["k"], |b, scope| {
        let op = ddl::create_index("cold_a_idx", "cold_a")
            .field("k")
            .build(scope)
            .expect("create_index builder");
        b.create_index("idx", op);
    })
    .await;
    let db = shamir.get_db("testdb").expect("db");
    let repo = db.get_repo("main").expect("repo");
    assert!(repo.table_release_probes("cold_b").is_empty());
    let rendered = exporter_render(&shamir).await;
    assert!(repo.table_release_probes("cold_b").is_empty());
    let row = sample(&rendered, "shamir_index_entries", &["index=\"cold_a_idx\""]);
    assert!(row.ends_with(" 0"), "cold_a index: {row}");
    for (metric, value) in [
        ("shamir_export_tables_known", 2),
        ("shamir_export_tables_skipped", 1),
        ("shamir_export_tables_truncated", 0),
    ] {
        let line = sample(&rendered, metric, &["db=\"testdb\"", "repo=\"main\""]);
        assert!(line.ends_with(&format!(" {value}")), "{metric}: {line}");
    }
}

/// 33 open indexed tables prove truncation counts
/// index rows: 32 keep labels, one folds into `(other)`, zero is skipped.
#[tokio::test]
async fn table_cap_aggregates_into_other_with_companion_gauges() {
    let tables: Vec<TableConfig> = (0..33)
        .map(|i| TableConfig::new(format!("t{i:02}")))
        .collect();
    let shamir = boot_testdb(tables).await;
    execute_batch(&shamir, &["k"], |b, scope| {
        for i in 0..33 {
            let op = ddl::create_index(format!("idx_t{i:02}"), format!("t{i:02}"))
                .field("k")
                .build(scope)
                .expect("create_index builder");
            b.create_index(format!("idx{i}"), op);
        }
    })
    .await;
    let rendered = exporter_render(&shamir).await;
    let named: Vec<_> = rendered
        .lines()
        .filter(|line| {
            line.starts_with("shamir_index_entries{") && !line.contains("table=\"(other)\"")
        })
        .collect();
    assert_eq!(
        named.len(),
        INDEX_INDEXES_CAP,
        "index-row cap honored: {rendered}"
    );
    for (metric, expected) in [
        ("shamir_export_tables_known", 33),
        ("shamir_export_tables_skipped", 0),
        ("shamir_export_tables_truncated", 1),
    ] {
        let line = sample(&rendered, metric, &["db=\"testdb\"", "repo=\"main\""]);
        assert!(line.ends_with(&format!(" {expected}")), "{metric}: {line}");
    }
    let other = sample(
        &rendered,
        "shamir_index_entries",
        &["db=\"testdb\"", "repo=\"main\"", "table=\"(other)\""],
    );
    assert!(other.ends_with(" 0"), "folded row total: {other}");
}

/// Export the live map, persisted mark and repository admission state.
#[tokio::test]
async fn interner_gauges_match_repo_interner_state() {
    let shamir = boot_testdb(vec![TableConfig::new("users")]).await;
    execute_batch(&shamir, &["email"], |b, scope| {
        let op = ddl::create_index("email_idx", "users")
            .field("email")
            .build(scope)
            .expect("create_index builder");
        b.create_index("idx", op);
    })
    .await;
    execute_batch(&shamir, &["email", "note"], |b, scope| {
        let doc = write::doc()
            .set("email", "a@x")
            .expect("doc field")
            .set("note", "first")
            .expect("doc field");
        let op = write::insert("users")
            .row(doc)
            .build(scope)
            .expect("insert builder");
        b.insert("ins1", op);
    })
    .await;
    let instance = shamir.get_db("testdb").expect("db exists");
    let repo = instance.get_repo("main").expect("repo exists");
    let interner_manager = repo.repo_interner().await.expect("repo interner");
    let interner = interner_manager.get().await.expect("interner");
    let expected_names = interner.len();
    let (charged_names, logical_bytes) = interner.quota_usage();
    let limits = interner.quota_limits().expect("repository quota");
    let expected_high_water = interner_manager.persisted_high_water();
    let rendered = exporter_render(&shamir).await;
    for (metric, expected) in [
        ("shamir_interner_repo_names", charged_names),
        ("shamir_interner_repo_logical_bytes", logical_bytes),
        ("shamir_interner_repo_max_names", limits.max_names),
        ("shamir_interner_repo_max_bytes", limits.max_bytes),
    ] {
        let line = sample(&rendered, metric, &["db=\"testdb\"", "repo=\"main\""]);
        assert!(line.ends_with(&format!(" {expected}")), "{line}");
    }
    let names = sample(
        &rendered,
        "shamir_interner_names",
        &["db=\"testdb\"", "repo=\"main\""],
    );
    assert!(
        names.ends_with(&format!(" {expected_names}")),
        "interner names match live len: {names}"
    );
    let high_water = sample(
        &rendered,
        "shamir_interner_high_water",
        &["db=\"testdb\"", "repo=\"main\""],
    );
    assert!(
        high_water.ends_with(&format!(" {expected_high_water}")),
        "high water matches persisted mark: {high_water}"
    );
}

#[test]
fn process_budget_export_renders_unlabelled_series_values() {
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(3, 5)));
    let interner = Interner::with_process_budget(Arc::clone(&budget));
    interner.touch_ind("aa").expect("touch aa");
    interner.touch_ind("bb").expect("touch bb");
    assert!(
        interner.touch_ind("ccc").is_err(),
        "bytes limit trips after names rollback"
    );
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    metrics::with_local_recorder(&recorder, || {
        register_index_interner_metrics();
        record_process_budget_usage(&budget.usage());
        record_process_budget_usage(&budget.usage());
    });
    let rendered = handle.render();
    let resident = process_resident_bytes(2, 4).to_string();
    let expected = [
        ("shamir_interner_process_names", "2"),
        ("shamir_interner_process_logical_bytes", "4"),
        ("shamir_interner_process_resident_bytes", resident.as_str()),
        ("shamir_interner_process_max_names", "3"),
        ("shamir_interner_process_max_bytes", "5"),
        ("shamir_interner_process_rejected_total", "1"),
    ];
    for (name, value) in expected {
        let line = unlabelled_sample(&rendered, name);
        assert_eq!(
            line,
            format!("{name} {value}").as_str(),
            "unlabelled sample: {rendered}"
        );
    }
    for name in [
        "shamir_interner_process_names",
        "shamir_interner_process_logical_bytes",
        "shamir_interner_process_resident_bytes",
        "shamir_interner_process_max_names",
        "shamir_interner_process_max_bytes",
    ] {
        assert!(
            rendered.contains(&format!("# TYPE {name} gauge")),
            "gauge type line for {name}: {rendered}"
        );
    }
    assert!(
        rendered.contains("# TYPE shamir_interner_process_rejected_total counter"),
        "counter type line: {rendered}"
    );
    assert!(
        interner.touch_ind("ddd").is_err(),
        "second rejection keeps the counter monotonic"
    );
    metrics::with_local_recorder(&recorder, || {
        record_process_budget_usage(&budget.usage());
    });
    let rendered = handle.render();
    assert_eq!(
        unlabelled_sample(&rendered, "shamir_interner_process_rejected_total"),
        "shamir_interner_process_rejected_total 2",
        "monotonic counter: {rendered}"
    );
    assert_eq!(
        unlabelled_sample(&rendered, "shamir_interner_process_names"),
        "shamir_interner_process_names 2",
        "names stay absolute: {rendered}"
    );
    assert_eq!(
        unlabelled_sample(&rendered, "shamir_interner_process_logical_bytes"),
        "shamir_interner_process_logical_bytes 4",
        "bytes stay absolute: {rendered}"
    );
}

#[test]
fn process_budget_export_reads_process_global_usage() {
    let usage = process_interner_budget().usage();
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    metrics::with_local_recorder(&recorder, || {
        register_index_interner_metrics();
        record_process_budget_metrics();
    });
    let rendered = handle.render();
    let expected = [
        ("shamir_interner_process_names", usage.names),
        ("shamir_interner_process_logical_bytes", usage.logical_bytes),
        (
            "shamir_interner_process_resident_bytes",
            usage.resident_bytes,
        ),
        ("shamir_interner_process_max_names", usage.max_names),
        ("shamir_interner_process_max_bytes", usage.max_bytes),
        ("shamir_interner_process_rejected_total", usage.rejections),
    ];
    for (name, value) in expected {
        let line = unlabelled_sample(&rendered, name);
        assert_eq!(
            line,
            format!("{name} {value}").as_str(),
            "process-global sample for {name}: {rendered}"
        );
    }
}

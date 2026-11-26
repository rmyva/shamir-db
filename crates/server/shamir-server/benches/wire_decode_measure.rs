//! MessagePack request measurement through the production server handler.
//!
//! Every scenario is first executed once through the real handler and its reply
//! is decoded and checked (a successful batch reply with the expected result
//! count and, for reads, rows); the bench aborts before timing anything if a
//! scenario is refused or returns nothing. The timed cells then repeat the same
//! bytes, so mutating scenarios measure the repeated request (inserts append,
//! the DDL request takes the `if_not_exists` path of objects that already
//! exist). The session is a superuser one: DDL is an admin operation.
use std::hint::black_box;
use std::sync::Arc;

use bench_scale_tool::Harness;
use serde::de::DeserializeOwned;
use serde::Serialize;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{create_index, create_table};
use shamir_query_builder::query::Query;
use shamir_query_builder::write;
use shamir_query_builder::{doc, q};
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_server::db_handler::ShamirDbHandler;
use shamir_types::types::value::QueryValue;

const DB: &str = "wire_bench";
const SEEDED_USERS: i64 = 40;

fn session() -> Session {
    Session::new(
        [1; 16],
        "bench".into(),
        SessionPermissions::from_roles(vec!["superuser".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x77; 32],
        UnixNanos::now().as_u64(),
    )
}

fn request(batch: Batch) -> DbRequest {
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: DB.into(),
        batch: batch.build(),
    }
}

fn row(id: i64) -> QueryValue {
    doc! { "id" => id, "name" => "Ada", "active" => true }.into()
}

fn user_row(id: i64) -> QueryValue {
    let active = id % 2 == 0;
    let age = 15 + id % 40;
    let tier = if id % 3 == 0 { "gold" } else { "silver" };
    doc! { "id" => id, "name" => "Ada", "active" => active, "age" => age, "tier" => tier }.into()
}

/// One measured request and what its successful reply must contain.
struct Scenario {
    name: &'static str,
    request: DbRequest,
    /// Number of aliases the reply must carry.
    results: usize,
    /// An alias whose result must carry at least this many records.
    min_rows: Option<(&'static str, usize)>,
}

fn scenarios() -> Vec<Scenario> {
    let mut point = Batch::new();
    point.id("point");
    point.query(
        "read",
        Query::from("users")
            .where_eq("id", 7_i64)
            .select(["id", "name"]),
    );
    let mut insert = Batch::new();
    insert.id("insert");
    insert.insert("put", write::insert("events").row(row(8)));
    let mut bulk = Batch::new();
    bulk.id("bulk");
    // The default request limit is 50 queries per batch; 1000 is the engine ceiling.
    bulk.limits(BatchLimits {
        max_queries: 1000,
        ..BatchLimits::default()
    });
    for i in 0..1000_i64 {
        bulk.insert(format!("put{i}"), write::insert("events").row(row(i)));
    }
    let mut filtered = Batch::new();
    filtered.id("filtered");
    filtered.query("filtered", q!(from users where age > 18 && (active == true || tier == "gold") select id, name, profile.city limit 25));
    let mut ddl = Batch::new();
    ddl.id("ddl");
    let table = ddl.create_table("table", create_table("measured").if_not_exists());
    for (name, field) in [("idx_a", "name"), ("idx_b", "age"), ("idx_c", "active")] {
        let index = ddl.create_index(
            name,
            create_index(name, "measured")
                .if_not_exists()
                .hash(vec![vec![field.to_string()]])
                .unwrap(),
        );
        ddl.after(&index, &table);
    }
    vec![
        Scenario {
            name: "point_read",
            request: request(point),
            results: 1,
            min_rows: Some(("read", 1)),
        },
        Scenario {
            name: "single_insert",
            request: request(insert),
            results: 1,
            min_rows: None,
        },
        Scenario {
            name: "batch_1000_inserts",
            request: request(bulk),
            results: 1000,
            min_rows: None,
        },
        Scenario {
            name: "nested_filtered_projection",
            request: request(filtered),
            results: 1,
            min_rows: Some(("filtered", 1)),
        },
        Scenario {
            name: "ddl_create_table_indexes",
            request: request(ddl),
            results: 4,
            min_rows: None,
        },
    ]
}

async fn setup() -> (Arc<ShamirDbHandler>, Arc<Session>) {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db(DB).await.unwrap();
    let config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("events"));
    db.add_repo(DB, config).await.unwrap();
    // Rows read by the point and filtered scenarios; written once, outside the timed cells.
    let mut seed = Batch::new();
    seed.id("seed");
    for i in 0..SEEDED_USERS {
        seed.insert(format!("u{i}"), write::insert("users").row(user_row(i)));
    }
    db.execute(DB, &seed.build()).await.unwrap();
    (Arc::new(ShamirDbHandler::new(db)), Arc::new(session()))
}

/// Decode a handler reply and confirm the scenario really executed.
fn check(scenario: &Scenario, reply: &[u8]) -> Result<(), String> {
    let response = match rmp_serde::from_slice::<DbResponse>(reply) {
        Ok(DbResponse::Batch { response }) => response,
        Ok(other) => return Err(format!("not a batch reply: {other:?}")),
        Err(error) => return Err(format!("undecodable reply: {error}")),
    };
    if response.results.len() != scenario.results {
        return Err(format!(
            "{} results {:?}, expected {}",
            response.results.len(),
            response.results.keys().take(8).collect::<Vec<_>>(),
            scenario.results
        ));
    }
    if let Some((alias, _)) = response.results.iter().find(|(_, r)| r.skipped) {
        return Err(format!("alias {alias} was skipped"));
    }
    if let Some((alias, min)) = scenario.min_rows {
        let rows = response.results.get(alias).map_or(0, |r| r.records.len());
        if rows < min {
            return Err(format!(
                "alias {alias} returned {rows} rows, expected at least {min}"
            ));
        }
    }
    Ok(())
}

/// True when the compact (positional) encoding decodes back to an equal value.
fn compact_roundtrips<T>(value: &T) -> bool
where
    T: Serialize + DeserializeOwned + PartialEq,
{
    rmp_serde::to_vec(value)
        .ok()
        .and_then(|bytes| rmp_serde::from_slice::<T>(&bytes).ok())
        .is_some_and(|decoded| decoded == *value)
}

/// Encode and decode cells for a sub-value that does round-trip in compact form.
fn bench_fallback<T>(harness: &mut Harness, scenario: &str, kind: &str, value: &T)
where
    T: Serialize + DeserializeOwned + Clone + 'static,
{
    let named = rmp_serde::to_vec_named(value).unwrap();
    let compact = rmp_serde::to_vec(value).unwrap();
    eprintln!(
        "WIRE_DECODE_FALLBACK scenario={scenario} kind={kind} named_bytes={} compact_bytes={}",
        named.len(),
        compact.len()
    );
    let original = value.clone();
    harness.bench(&format!("{scenario}/{kind}_encode_named"), move || {
        black_box(rmp_serde::to_vec_named(black_box(&original)).unwrap());
    });
    let original = value.clone();
    harness.bench(&format!("{scenario}/{kind}_encode_compact"), move || {
        black_box(rmp_serde::to_vec(black_box(&original)).unwrap());
    });
    harness.bench(&format!("{scenario}/{kind}_decode_named"), move || {
        black_box(rmp_serde::from_slice::<T>(black_box(&named)).unwrap());
    });
    harness.bench(&format!("{scenario}/{kind}_decode_compact"), move || {
        black_box(rmp_serde::from_slice::<T>(black_box(&compact)).unwrap());
    });
}

fn main() {
    let mut harness = Harness::new("wire_decode_measure", env!("CARGO_MANIFEST_DIR"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (handler, session) = runtime.block_on(setup());
    let scenarios = scenarios();

    // Execute every scenario once and refuse to time anything that does not succeed.
    let mut refused = false;
    for scenario in &scenarios {
        let bytes = rmp_serde::to_vec_named(&scenario.request).unwrap();
        let reply = runtime.block_on(handler.handle(
            &session,
            &bytes,
            &ConnectionServices::without_push(0),
        ));
        let verdict = match reply {
            Ok(reply) => check(scenario, &reply),
            Err(error) => Err(format!("handler error: {error:?}")),
        };
        eprintln!(
            "WIRE_DECODE_E2E_CHECK scenario={} ok={} detail={}",
            scenario.name,
            verdict.is_ok(),
            verdict.as_ref().err().map_or("none", String::as_str)
        );
        refused |= verdict.is_err();
    }
    assert!(
        !refused,
        "a scenario did not execute successfully; nothing is timed"
    );

    for Scenario {
        name: scenario,
        request,
        ..
    } in scenarios
    {
        // E2E includes server request validation/decode, preflight/authorization,
        // DB handling and response encoding. Excludes setup, transport/TLS/network.
        let named = rmp_serde::to_vec_named(&request).unwrap();
        let compact_request = rmp_serde::to_vec(&request);
        let compact_bytes = compact_request.as_ref().ok();
        let compact_decode = compact_bytes.map(|b| rmp_serde::from_slice::<DbRequest>(b));
        eprintln!("WIRE_DECODE_METRIC scenario={scenario} named_request_bytes={} compact_request_bytes={} compact_request_roundtrip={}", named.len(), compact_bytes.map_or(0, |b| b.len()), compact_decode.as_ref().is_some_and(Result::is_ok));
        let req = request.clone();
        harness.bench(&format!("{scenario}/encode_named"), move || {
            black_box(rmp_serde::to_vec_named(black_box(&req)).unwrap());
        });
        let bytes = named.clone();
        harness.bench(&format!("{scenario}/decode_named"), move || {
            black_box(rmp_serde::from_slice::<DbRequest>(black_box(&bytes)).unwrap());
        });

        if let (Some(compact_bytes), Some(compact_req)) = (
            compact_bytes,
            compact_decode
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .cloned(),
        ) {
            let req = compact_req;
            harness.bench(&format!("{scenario}/encode_compact"), move || {
                black_box(rmp_serde::to_vec(black_box(&req)).unwrap());
            });
            let bytes = compact_bytes.to_vec();
            harness.bench(&format!("{scenario}/decode_compact"), move || {
                black_box(rmp_serde::from_slice::<DbRequest>(black_box(&bytes)).unwrap());
            });
            eprintln!(
                "WIRE_DECODE_COMPACT scenario={scenario} kind=DbRequest bytes={}",
                compact_bytes.len()
            );
        } else {
            let error = compact_decode
                .as_ref()
                .and_then(|d| d.as_ref().err())
                .map_or_else(|| "compact encode failed".to_owned(), ToString::to_string);
            eprintln!("WIRE_DECODE_COMPACT scenario={scenario} roundtrip=false error={error}");
            if let DbRequest::Execute { batch, .. } = &request {
                let batch_named = rmp_serde::to_vec_named(batch).unwrap();
                let batch_compact = rmp_serde::to_vec(batch).unwrap();
                let batch_decode = rmp_serde::from_slice::<shamir_query_types::batch::BatchRequest>(
                    &batch_compact,
                );
                let mut named_probe = batch.clone();
                named_probe.name = Some("compact-probe".into());
                let named_probe_bytes = rmp_serde::to_vec(&named_probe).unwrap();
                let named_probe_decode = rmp_serde::from_slice::<
                    shamir_query_types::batch::BatchRequest,
                >(&named_probe_bytes);
                eprintln!(
                    "WIRE_DECODE_ISOLATION scenario={scenario} type=BatchRequest named_bytes={} compact_bytes={} compact_roundtrip={} error={} name_present_probe_roundtrip={} name_present_probe_error={}",
                    batch_named.len(), batch_compact.len(), batch_decode.is_ok(),
                    batch_decode.as_ref().err().map(ToString::to_string).unwrap_or_else(|| "none".into()),
                    named_probe_decode.is_ok(),
                    named_probe_decode.as_ref().err().map(ToString::to_string).unwrap_or_else(|| "none".into())
                );

                // Largest sub-values that compact-roundtrip to an EQUAL value: the whole
                // `queries` map, and the largest single entry of it.
                if compact_roundtrips(&batch.queries) {
                    bench_fallback(&mut harness, scenario, "queries_map", &batch.queries);
                } else {
                    eprintln!(
                        "WIRE_DECODE_FALLBACK scenario={scenario} kind=queries_map roundtrip=false"
                    );
                }
                let mut largest: Option<(&String, &shamir_query_types::batch::QueryEntry, usize)> =
                    None;
                let mut roundtrip_count = 0usize;
                let mut ties = 0usize;
                for (alias, entry) in batch.queries.iter() {
                    if !compact_roundtrips(entry) {
                        eprintln!(
                            "WIRE_DECODE_ENTRY scenario={scenario} alias={alias} roundtrip=false"
                        );
                        continue;
                    }
                    roundtrip_count += 1;
                    let size = rmp_serde::to_vec_named(entry).unwrap().len();
                    match largest {
                        Some((_, _, best)) if size == best => ties += 1,
                        Some((_, _, best)) if size < best => {}
                        _ => {
                            ties = 1;
                            largest = Some((alias, entry, size));
                        }
                    }
                }
                if let Some((alias, entry, _)) = largest {
                    eprintln!("WIRE_DECODE_FALLBACK scenario={scenario} kind=query_entry alias={alias} roundtrip_entries={roundtrip_count}/{} max_named_ties={ties}", batch.queries.len());
                    bench_fallback(&mut harness, scenario, "query_entry", entry);
                }
            }
        }

        let handler = Arc::clone(&handler);
        let session = Arc::clone(&session);
        let bytes = named;
        harness.bench_async(&format!("{scenario}/end_to_end"), move || {
            let handler = Arc::clone(&handler);
            let session = Arc::clone(&session);
            let bytes = bytes.clone();
            async move {
                let response = handler
                    .handle(&session, &bytes, &ConnectionServices::without_push(0))
                    .await
                    .unwrap();
                black_box(response);
            }
        });
    }
    harness.run();
}

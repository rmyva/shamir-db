//! Follower-side drivers: in-process fresh followers, seeded homes opened
//! from disk, row/bookmark/status observations, and the supervisor wired to
//! the real wire factory (production `build_prod_factory`).

use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use shamir_client::{Client, ConnectOptions};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_db::SystemStoreConfig;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::{named_row, FieldNames, SlotLabels};
use shamir_query_types::admin::{
    SeedInstallationState, SeedRepositoryLiveStatus, SeedStatusRow, SeedSubscriptionLiveStatus,
};
use shamir_query_types::batch::BatchError;
use shamir_query_types::read::receipts::TypedReplyDto;
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord};
use shamir_query_types::wire::repl::ReplRequest;
use shamir_server::replication::prod_factory::build_prod_factory;
use shamir_server::replication::supervisor::SubscriptionSupervisor;
use shamir_server::replication::ReplicatorPassword;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::QueryValue;
use zeroize::Zeroizing;

use super::child;
use super::wire;

/// A fresh, empty in-memory follower home with db app / repo main and the
/// two replicated tables already attached (mirrors
/// `recovery_gap_consumer_tests::open`).
pub async fn fresh_in_memory() -> ShamirDb {
    let follower = ShamirDb::init_memory().await.expect("follower init");
    follower.create_db(wire::DB).await.expect("create_db");
    let mut config = RepoConfig::new(wire::REPO, BoxRepoFactory::in_memory());
    for table in wire::TABLES {
        config = config.add_table(TableConfig::new(table));
    }
    follower
        .add_repo(wire::DB, config)
        .await
        .expect("follower repo");
    follower
}

/// Open a seeded/installed follower home from disk. `init_seed` runs the
/// boot gate: an abandoned (incomplete) installation is never registered.
/// A previous instance dropped just before still holds the fjall file lock
/// until its background handles release it, so a `Locked` error is retried.
pub async fn open_home(data_dir: &Path) -> ShamirDb {
    for _ in 0..100 {
        // Boxed: keeps the in-process engine future off the debug test-thread stack.
        match Box::pin(ShamirDb::init_seed(SystemStoreConfig::Fjall(
            data_dir.join("shamir_db_meta.redb"),
        )))
        .await
        {
            Ok(home) => return home,
            Err(e) if e.to_string().contains("Locked") => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => panic!("open follower home: {e}"),
        }
    }
    panic!("fjall lock was not released within the retry window");
}

/// True when an ordinary read of `table` is refused with the typed
/// `resync_required` quarantine error (S5c-X PR8b).
pub async fn read_refused_resync(home: &ShamirDb, table: &str) -> bool {
    let mut batch = Batch::new();
    batch.id(1);
    batch.query(
        "rows",
        Query::with_repo(wire::REPO, table)
            .build()
            .expect("read query"),
    );
    // Boxed: keeps the in-process engine future off the debug test-thread stack.
    matches!(
        Box::pin(home.execute(wire::DB, &batch.build())).await,
        Err(BatchError::ResyncRequired { .. })
    )
}

/// Full row set of `table`, sorted by `id`, each row with its record id as
/// `_id`, as a client reads it.
pub async fn rows(home: &ShamirDb, table: &str) -> Vec<QueryValue> {
    let mut batch = Batch::new();
    batch.id(2);
    batch.query(
        "rows",
        Query::with_repo(wire::REPO, table)
            .build()
            .expect("read query"),
    );
    // Boxed: keeps the in-process engine future off the debug test-thread stack.
    let response = Box::pin(home.execute(wire::DB, &batch.build()))
        .await
        .expect("read");
    let result = &response.results[&OpSlot(0)];
    assert!(!result.skipped, "home read skipped: {result:?}");
    assert!(
        result.corrupt_records.is_empty(),
        "home read corrupt: {result:?}",
    );
    let names = reverse_dictionary(home).await;
    let mut rows: Vec<QueryValue> = result
        .records
        .iter()
        .map(|record| {
            let fields =
                named_row(record, &names, &SlotLabels::default()).unwrap_or_else(|error| {
                    panic!("home row is not a named numeric row ({error}): {record:?}")
                });
            let QueryRecord::Full(_, Some(id)) = record else {
                panic!("home row carries no record id: {record:?}");
            };
            let mut row = new_map_wc(fields.len() + 1);
            row.insert("_id".to_string(), QueryValue::Str(id.to_string()));
            row.extend(fields);
            QueryValue::Map(row)
        })
        .collect();
    wire::sort_rows(&mut rows);
    rows
}

/// The follower home's reverse repo dictionary (id -> spelling). The
/// in-process read contract is numeric: rows arrive as id-keyed
/// `QueryRecord::Full` maps, so the harness resolves names through the repo
/// interner the follower apply path interned into.
async fn reverse_dictionary(home: &ShamirDb) -> FieldNames {
    let instance = home
        .get_db(wire::DB)
        .and_then(|db| db.get_repo(wire::REPO))
        .expect("home repo registered");
    let manager = instance.repo_interner().await.expect("repo interner");
    let interner = manager.get().await.expect("interner loaded");
    let snapshot = interner
        .dictionary_snapshot(0)
        .expect("dictionary snapshot");
    let pairs: Vec<(FieldId, &str)> = snapshot
        .entries
        .iter()
        .map(|(key, name)| {
            (
                FieldId::new(key.id()).expect("dictionary ids are nonzero"),
                name.as_str(),
            )
        })
        .collect();
    FieldNames::from_pairs(pairs).expect("reverse dictionary is a bijection")
}

pub async fn bookmark(home: &ShamirDb) -> u64 {
    home.get_db(wire::DB)
        .and_then(|db| db.get_repo(wire::REPO))
        .expect("home repo registered")
        .replication_bookmark()
        .await
        .expect("bookmark read")
}

/// The subscription's status entry (SEED-4 enriched record) as a value map,
/// or `None` while the catalogue has no such subscription.
///
/// The numeric wire carries the status as the typed reply record
/// `TypedReplyDto::SeedRepositoryStatusLive` (reply id 8); `QueryRecord`
/// deliberately has NO generic named-field view for typed replies
/// (`QueryRecord::as_value` returns `Null`), so the row is projected into a
/// `QueryValue` map here — the same key spellings the producer's record
/// uses ("state", "installation_state", ...) — and every downstream
/// `str_field`/`u64_field` reader is unchanged.
pub async fn status_of(home: &ShamirDb, name: &str) -> Option<QueryValue> {
    let mut batch = Batch::new();
    batch.id(3);
    batch.op("status", ddl::replication_status());
    // Boxed: keeps the in-process engine future off the debug test-thread stack.
    let response = Box::pin(home.execute(wire::DB, &batch.build()))
        .await
        .expect("status");
    let entry = &response.results[&OpSlot(0)];
    let record = entry.records.first()?;
    let QueryRecord::TypedReply(dto) = record else {
        panic!(
            "replication status must arrive as the typed SeedRepositoryStatusLive reply, got {record:?}"
        );
    };
    let TypedReplyDto::SeedRepositoryStatusLive(SeedSubscriptionLiveStatus { subscriptions }) =
        &**dto
    else {
        panic!("replication status reply id mismatch: {dto:?}");
    };
    subscriptions.iter().find_map(|row| match row {
        SeedStatusRow::Repository(row) if row.name == name => Some(repository_row_value(row)),
        SeedStatusRow::Catalogue(row) => {
            let fields = row.fields();
            if fields.get("name").and_then(QueryValue::as_str) == Some(name) {
                Some(fields.clone())
            } else {
                None
            }
        }
        _ => None,
    })
}

/// Opt/nested-literal helpers for the repository-row value projection.
fn opt_str(value: &Option<String>) -> QueryValue {
    value
        .as_ref()
        .map(|s| QueryValue::Str(s.clone()))
        .unwrap_or(QueryValue::Null)
}

fn opt_u64(value: &Option<u64>) -> QueryValue {
    value
        .map(|v| QueryValue::Int(i64::try_from(v).expect("status u64 fits i64")))
        .unwrap_or(QueryValue::Null)
}

fn opt_identity(value: &Option<shamir_query_types::admin::SeedLineageIdentity>) -> QueryValue {
    let Some(identity) = value else {
        return QueryValue::Null;
    };
    let mut map = new_map_wc(2);
    map.insert(
        "lineage_id".to_string(),
        QueryValue::Bin(identity.lineage_id.to_vec()),
    );
    map.insert(
        "history_epoch".to_string(),
        QueryValue::Int(i64::try_from(identity.history_epoch).expect("epoch fits i64")),
    );
    QueryValue::Map(map)
}

fn installation_state_str(state: &SeedInstallationState) -> QueryValue {
    QueryValue::Str(
        match state {
            SeedInstallationState::Ordinary => "ordinary",
            SeedInstallationState::Installing => "installing",
            SeedInstallationState::Complete => "complete",
        }
        .to_string(),
    )
}

/// The typed 23-field repository row projected to the producer's named
/// key spellings (all 23 keys always present; absent facts are NIL).
fn repository_row_value(row: &SeedRepositoryLiveStatus) -> QueryValue {
    let mut map = new_map_wc(23);
    let mut put = |key: &str, value: QueryValue| {
        map.insert(key.to_string(), value);
    };
    put("db", QueryValue::Str(row.db.clone()));
    put("repo", QueryValue::Str(row.repo.clone()));
    put("name", QueryValue::Str(row.name.clone()));
    put("state", QueryValue::Str(row.state.clone()));
    put(
        "subscription_state",
        QueryValue::Str(row.subscription_state.clone()),
    );
    put("status_message", opt_str(&row.status_message));
    put("last_terminal_reason", opt_str(&row.last_terminal_reason));
    put("recorded_identity", opt_identity(&row.recorded_identity));
    put("observed_identity", opt_identity(&row.observed_identity));
    put("upstream_bookmark", opt_u64(&row.upstream_bookmark));
    put("next_pull_version", opt_u64(&row.next_pull_version));
    put(
        "local_consistent_version",
        opt_u64(&row.local_consistent_version),
    );
    put("certified_gap_first", opt_u64(&row.certified_gap_first));
    put("certified_gap_through", opt_u64(&row.certified_gap_through));
    put("artifact_digest", opt_str(&row.artifact_digest));
    put("source_db", opt_str(&row.source_db));
    put("source_repo", opt_str(&row.source_repo));
    put(
        "source_lineage_id",
        row.source_lineage_id
            .map(|id| QueryValue::Bin(id.to_vec()))
            .unwrap_or(QueryValue::Null),
    );
    put("source_history_epoch", opt_u64(&row.source_history_epoch));
    put("seed_source_version", opt_u64(&row.seed_source_version));
    put(
        "local_baseline_version",
        opt_u64(&row.local_baseline_version),
    );
    put("schema_digest", opt_str(&row.schema_digest));
    put(
        "installation_state",
        installation_state_str(&row.installation_state),
    );
    QueryValue::Map(map)
}

pub fn field<'a>(entry: &'a QueryValue, key: &str) -> &'a QueryValue {
    entry
        .get(key)
        .unwrap_or_else(|| panic!("status entry missing {key}: {entry:?}"))
}

pub fn str_field<'a>(entry: &'a QueryValue, key: &str) -> &'a str {
    field(entry, key)
        .as_str()
        .unwrap_or_else(|| panic!("status field {key} is not a string: {entry:?}"))
}

pub fn u64_field(entry: &QueryValue, key: &str) -> Option<u64> {
    match field(entry, key) {
        QueryValue::Null => None,
        value => Some(
            value
                .as_i64()
                .unwrap_or_else(|| panic!("status field {key} is not numeric: {value:?}"))
                as u64,
        ),
    }
}

/// The production supervisor over `home`, pulling from the leader child
/// through the real TLS+SCRAM wire factory. Constructing it also installs
/// the resume-validation probe on `home` (supervisor boot wiring), so
/// Resume validation uses the same authenticated Hello the loop uses.
pub fn supervisor(home: &Arc<ShamirDb>) -> SubscriptionSupervisor {
    let factory = build_prod_factory(
        Some(child::REPLICATOR.to_string()),
        Some(ReplicatorPassword::from(child::REPLICATOR_PW.to_string())),
        "localhost".to_string(),
        Default::default(),
    )
    .expect("replicator credentials resolve");
    SubscriptionSupervisor::new(home.clone(), factory, "seed-e2e-follower")
        .with_poll_wait_ms(200)
        .with_max_iterations(400)
        .with_validate_replicated_payload(false)
}

/// Bounded, deadline-based wait on an observable condition. Each poll is
/// individually bounded by the same absolute deadline; diagnostics run once
/// after timeout and have their own short bound.
pub async fn wait_until<F, Fut>(
    what: &str,
    deadline: Duration,
    home: &ShamirDb,
    leader_addr: SocketAddr,
    mut condition: F,
) where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let end = tokio::time::Instant::now() + deadline;
    loop {
        // Boxed: the polled condition drives the in-process engine.
        match tokio::time::timeout_at(end, Box::pin(condition())).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(_) => break,
        }
        let now = tokio::time::Instant::now();
        if now >= end {
            break;
        }
        tokio::time::sleep_until((now + Duration::from_millis(100)).min(end)).await;
        if tokio::time::Instant::now() >= end {
            break;
        }
    }

    let follower = async {
        let mut batch = Batch::new();
        batch.id(4);
        batch.op("status", ddl::replication_status());
        let status = home.execute(wire::DB, &batch.build()).await;
        let status = match status {
            Ok(response) => format!("Ok({:?})", response.results.get(&OpSlot(0))),
            Err(error) => format!("Err({error:?})"),
        };
        let bookmark = match home.get_db(wire::DB).and_then(|db| db.get_repo(wire::REPO)) {
            Some(repo) => format!("{:?}", repo.replication_bookmark().await),
            None => "Err(repo not registered)".to_string(),
        };
        (status, bookmark)
    };
    let leader = async {
        match Client::connect({
            let mut new_options = ConnectOptions::new(
                leader_addr,
                "localhost".to_string(),
                child::REPLICATOR.to_string(),
                Zeroizing::new(child::REPLICATOR_PW.as_bytes().to_vec()),
            );
            new_options.accept_new_host = true;
            new_options.connect_timeout = Some(Duration::from_secs(15));
            new_options.request_timeout = Some(Duration::from_secs(35));
            new_options
        })
        .await
        {
            Ok(client) => format!(
                "{:?}",
                client
                    .repl(ReplRequest::Hello {
                        proto_ver: 1,
                        node_id: "seed-e2e-timeout-diagnostic".to_string(),
                        capabilities: None,
                    })
                    .await
            ),
            Err(error) => format!("connect error: {error:?}"),
        }
    };
    // Boxed: the cold timeout diagnostics stay out of this future's inline state.
    let (follower_snapshot, leader_snapshot) = Box::pin(async {
        tokio::join!(
            tokio::time::timeout(Duration::from_secs(3), follower),
            tokio::time::timeout(Duration::from_secs(3), leader),
        )
    })
    .await;
    panic!(
        "timed out waiting for {what} (deadline {deadline:?}); follower={follower_snapshot:?}; leader Hello={leader_snapshot:?}"
    );
}

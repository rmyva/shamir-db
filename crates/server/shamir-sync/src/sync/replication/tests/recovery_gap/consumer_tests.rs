//! S5c consumer contracts over raw fjall + runtime teardown, not simulated gaps.
//! A separate durable marker fixture retains consumer/supervisor gap refusal.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use shamir_db::engine::meta::repl::bookmark_v3::{save_bookmark_v3, BookmarkV3};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig, RepoInstance};
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::tx::apply_replicated::apply_replicated_batch;
use shamir_db::engine::tx::{ApplyOutcome, ApplyPolicy, ReplicatedEvent};
use shamir_db::storage::storage_fjall::FjallRepo;
use shamir_db::storage::types::{RecordKey, Repo};
use shamir_db::types::record_id::RecordId;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    list_subscriptions, repl_scope, replication_profile, subscription,
};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::response::BatchResponseExt;
use shamir_query_builder::write::doc as doc_builder;
use shamir_query_builder::write::insert;
use shamir_query_types::admin::{ReplDirection, ReplMode, SeedStatusRow};
use shamir_query_types::batch::BatchError;
use shamir_query_types::read::filter::query_value_to_filter_value;
use shamir_query_types::read::{QueryRecord, TypedReplyDto};
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::write::DVal;
use shamir_tx::changefeed::{encode_gap_marker, gap_marker_key};
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::test_support::{field_scope, pull_body_events, status_rows};
use crate::replication::follower_loop::{run_follower_loop, FollowerLoopConfig};
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;
use crate::replication::supervisor::{ReplSourceFactory, SubscriptionSupervisor};

use super::converge::{
    recording_factory, run_until_bookmark, wait_for_bookmark, wait_for_sub_terminal_state,
};

fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

// The whole-server futures driven here are large; keep them on the heap so a
// current-thread `block_on` does not overflow the 2 MiB test-thread stack.
fn block_on_boxed<F: Future>(rt: &Runtime, fut: F) -> F::Output {
    rt.block_on(Box::pin(fut))
}

// Deep debug-build engine poll frames: run the heaviest scenario on a roomy
// stack, as the server's lifecycle fixtures do.
fn on_big_stack(body: fn()) {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(body)
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

// A server restart reads the table's store id from its catalogue; this
// fixture's catalogue is fresh on each boot, so it names the id.
const ITEMS_STORE_ID: RecordId = RecordId([7; 16]);

// The catalogue is fresh on each boot; the DATA repo is the same raw fjall
// directory. This isolates certification from metadata/file-lock retry timing.
async fn open(path: Option<&Path>) -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("app").await.expect("create_db");
    let items = TableConfig::new("items");
    let (factory, items) = match path {
        Some(path) => (
            BoxRepoFactory::fjall_raw(path),
            items.with_store_id(ITEMS_STORE_ID),
        ),
        None => (BoxRepoFactory::in_memory(), items),
    };
    db.add_repo("app", RepoConfig::new("main", factory).add_table(items))
        .await
        .unwrap();
    db
}

fn repo(db: &ShamirDb) -> RepoInstance {
    db.get_db("app").unwrap().get_repo("main").unwrap()
}

async fn write(db: &ShamirDb, id: &str) -> u64 {
    let mut batch = Batch::new();
    batch.transactional();
    let (resolver, scope) = field_scope(db, "app", "main", &["id", "v"]).await;
    batch.scopes([scope]);
    batch
        .try_insert(
            "put",
            insert("items").row(doc! {
                "id" => id,
                "v" => 7,
            }),
            resolver.as_ref(),
        )
        .expect("fixture insert lowers through the dictionary scope");
    let response = db.execute("app", &batch.build()).await.unwrap();
    assert!(!response.results.is_empty(), "{response:?}");
    let repo = repo(db);
    let h = repo.current_commit_version().await.unwrap();
    repo.flush_buffers().await.unwrap();
    let journal = repo.read_changelog_bounded(1, 100).await.unwrap();
    assert!(journal.confirmed, "fixture journal must confirm its prefix");
    assert_eq!(journal.bound, h);
    h
}

async fn rows(db: &ShamirDb) -> Vec<QueryValue> {
    let mut batch = Batch::new();
    let handle = batch
        .try_query("rows", Query::from("items"))
        .expect("rows query builds");
    let response = db.execute("app", &batch.build()).await.unwrap();
    let result = response.result(&handle).expect("rows result");
    assert!(!result.skipped);
    assert!(result.corrupt_records.is_empty(), "{result:?}");
    // Rows arrive ID-keyed under the numeric field-id wire (the name-keyed
    // `as_value()` accessor only sees `Direct`/`Inserted` rows and would
    // report `Null` here): translate each body map with this db's
    // dictionary ids for the seeded `id`/`v` fields.
    let (resolver, _) = field_scope(db, "app", "main", &["id", "v"]).await;
    let id = resolver.field("id").expect("id interned");
    let v = resolver.field("v").expect("v interned");
    let mut rows: Vec<_> = result
        .records
        .iter()
        .map(|record| match record {
            QueryRecord::Full(DVal::Map(map), _) => {
                let mut row = shamir_db::types::common::new_map();
                row.insert(
                    "id".to_string(),
                    dval_query_value(
                        map.get(&id)
                            .unwrap_or_else(|| panic!("row is missing the id field")),
                    ),
                );
                row.insert(
                    "v".to_string(),
                    dval_query_value(
                        map.get(&v)
                            .unwrap_or_else(|| panic!("row is missing the v field")),
                    ),
                );
                QueryValue::Map(row)
            }
            other => panic!("expected an id-keyed row, got {other:?}"),
        })
        .collect();
    rows.sort_by(|left, right| {
        left.get("id")
            .and_then(QueryValue::as_str)
            .cmp(&right.get("id").and_then(QueryValue::as_str))
    });
    rows
}

/// `DVal` cell → `QueryValue` for the scalar shapes this fixture stores.
fn dval_query_value(value: &DVal) -> QueryValue {
    match value {
        DVal::Null => QueryValue::Null,
        DVal::Bool(flag) => QueryValue::from(*flag),
        DVal::Int(int) => QueryValue::from(*int),
        DVal::String(text) => QueryValue::from(text.as_str()),
        other => panic!("row value not representable in fixtures: {other:?}"),
    }
}

async fn run(follower: &ShamirDb, leader: &ShamirDb) -> Result<(), ReplError> {
    run_follower_loop(
        Arc::new(follower.clone()),
        Arc::new(InProcessReplSource::new(leader.clone())),
        FollowerLoopConfig::new("follower", "app", "main")
            .with_poll_wait_ms(0)
            .with_max_iterations(1),
        CancellationToken::new(),
    )
    .await
}

async fn create_subscription(follower: &ShamirDb) {
    let mut batch = Batch::new();
    batch.op(
        "profile",
        replication_profile("profile").stream(
            repl_scope("app").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    batch.op(
        "sub",
        subscription("sub", "tcp://leader:9000", "pub", "profile"),
    );
    let response = follower.execute("app", &batch.build()).await.unwrap();
    assert!(!response.results.is_empty(), "{response:?}");
}

async fn assert_admin_state(follower: &ShamirDb, expected_state: &str) {
    // `list_subscriptions` answers with its own typed reply record 11
    // (`ListSubscriptionsReceipt`, reply id 11); the persisted catalogue
    // state is echoed verbatim on the subscription row.
    let mut list = Batch::new();
    let handle = list.op("list", list_subscriptions());
    let response = follower
        .execute("app", &list.build())
        .await
        .expect("list_subscriptions returns its typed id-11 receipt");
    let result = response.result(&handle).expect("list_subscriptions result");
    let [record] = result.records.as_slice() else {
        panic!("expected exactly one list_subscriptions record, got {result:?}");
    };
    let QueryRecord::TypedReply(reply) = record else {
        panic!("list_subscriptions must be a typed reply row, got {record:?}");
    };
    let TypedReplyDto::ListSubscriptions(receipt) = reply.as_ref() else {
        panic!("list_subscriptions must carry the id-11 receipt, got {reply:?}");
    };
    assert_eq!(
        receipt.subscriptions.len(),
        1,
        "one subscription row expected: {:?}",
        receipt.subscriptions
    );
    let listed = &receipt.subscriptions[0];
    assert_eq!(listed.name, "sub");
    assert_eq!(listed.state, expected_state);

    let rows = status_rows(follower, "app").await;
    assert_eq!(rows.len(), 1);
    let SeedStatusRow::Repository(row) = &rows[0] else {
        panic!("expected a repository status row: {:?}", rows[0]);
    };
    assert_eq!(row.name, "sub");
    assert_eq!(row.state, expected_state);
    assert_eq!(row.subscription_state, expected_state);
}

#[test]
fn cold_reopen_reconciles_events_for_consumer_and_supervisor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leader");
    let rt = runtime();
    let h = block_on_boxed(&rt, async {
        let leader = open(Some(&path)).await;
        write(&leader, "before-crash").await
    });
    assert_eq!(h, 1);
    drop(rt);

    let rt = runtime();
    block_on_boxed(&rt, async {
        let leader = open(Some(&path)).await;
        let source = InProcessReplSource::new(leader.clone());
        let reply = source.pull("app", "main", 1, 100, None).await.unwrap();
        let ReplResponse::Pull { events, gap_at, .. } = reply else {
            panic!("expected real pull");
        };
        assert_eq!(gap_at, None);
        let events: Vec<ReplicatedEvent> = pull_body_events(&events);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event.commit_version, h);
        let journal = leader
            .read_changelog_from_journal("app", "main", 1, 100)
            .await
            .unwrap()
            .expect("journal present");
        assert_eq!(journal.gap_at, None);
        assert_eq!(journal.events.len(), 1);
        assert_eq!(journal.events[0].commit_version, h);
        let follower = open(None).await;
        run_until_bookmark(&follower, &leader, h).await;
        assert_eq!(repo(&follower).replication_bookmark().await.unwrap(), h);
        assert_eq!(rows(&follower).await, rows(&leader).await);

        let supervised = open(None).await;
        create_subscription(&supervised).await;
        let (factory, supervisor_log) = recording_factory(&leader);
        let supervisor =
            SubscriptionSupervisor::new(Arc::new(supervised.clone()), factory, "follower")
                .with_poll_wait_ms(20);
        supervisor.reconcile().await;
        // Unbounded loop: a single attempt may legitimately be an empty page or
        // a swallowed transient error, so converge on the durable bookmark.
        wait_for_bookmark(&supervised, h, &supervisor_log).await;
        assert_admin_state(&supervised, "active").await;
        assert_eq!(rows(&supervised).await, rows(&leader).await);
        supervisor.stop_all().await;

        let later = write(&leader, "after-crash").await;
        assert!(later > h);
        let fresh = open(None).await;
        run_until_bookmark(&fresh, &leader, later).await;
        assert_eq!(repo(&fresh).replication_bookmark().await.unwrap(), later);
        assert_eq!(rows(&fresh).await, rows(&leader).await);
    });
    drop(rt);
}

#[test]
fn explicit_persisted_gap_stops_consumer_and_supervisor_but_not_beyond_h() {
    on_big_stack(explicit_persisted_gap_stops_consumer_and_supervisor_but_not_beyond_h_body);
}

fn explicit_persisted_gap_stops_consumer_and_supervisor_but_not_beyond_h_body() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leader");
    let rt = runtime();
    let h = block_on_boxed(&rt, async {
        let leader = open(Some(&path)).await;
        write(&leader, "before-gap").await
    });
    drop(rt);

    let rt = runtime();
    block_on_boxed(&rt, async {
        let backing = FjallRepo::new(&path).expect("open stopped raw repository");
        let store = backing.store_get("__changelog__").await.unwrap();
        store
            .set(
                RecordKey::from_slice(&gap_marker_key()),
                encode_gap_marker((1, h)),
            )
            .await
            .unwrap();
        store.flush().await.unwrap();
        drop(store);
        drop(backing);
    });
    drop(rt);

    let rt = runtime();
    block_on_boxed(&rt, async {
        let leader = open(Some(&path)).await;
        let source = InProcessReplSource::new(leader.clone());
        let reply = source.pull("app", "main", 1, 100, None).await.unwrap();
        let ReplResponse::Pull { events, gap_at, .. } = reply else {
            panic!("expected real pull");
        };
        assert_eq!(gap_at, Some(1));
        let events: Vec<ReplicatedEvent> = pull_body_events(&events);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event.commit_version, h);
        let follower = open(None).await;
        let error = run(&follower, &leader).await.unwrap_err();
        assert!(matches!(
            error,
            ReplError::JournalGap {
                gap_at: 1,
                from_version: 1
            }
        ));
        assert_eq!(repo(&follower).replication_bookmark().await.unwrap(), 0);
        assert_eq!(repo(&follower).current_commit_version().await.unwrap(), 0);
        assert!(rows(&follower).await.is_empty());

        create_subscription(&follower).await;
        let leader_clone = leader.clone();
        let factory: ReplSourceFactory = Arc::new(move |_| {
            Arc::new(InProcessReplSource::new(leader_clone.clone())) as Arc<dyn ReplSource>
        });
        let supervisor =
            SubscriptionSupervisor::new(Arc::new(follower.clone()), factory, "follower")
                .with_poll_wait_ms(20);
        supervisor.reconcile().await;
        wait_for_sub_terminal_state(&follower, "resync_required").await;
        // The terminal refusal ends the loop, so the join returns promptly.
        supervisor.wait_for_subscription("sub").await;
        assert_admin_state(&follower, "resync_required").await;
        supervisor.reconcile().await;
        assert_eq!(
            supervisor.active_count(),
            0,
            "terminal refusal is not restarted"
        );
        assert_admin_state(&follower, "resync_required").await;
        assert_eq!(repo(&follower).replication_bookmark().await.unwrap(), 0);
        assert_eq!(repo(&follower).current_commit_version().await.unwrap(), 0);
        // S5c-X PR8b: reads of a quarantined destination fail closed. `sub`
        // covers `app/main` and the supervisor just marked it
        // `resync_required`, so an ordinary batch read of the same repo is
        // refused with the typed `BatchError::ResyncRequired` (code
        // `resync_required`) — it no longer returns (empty) rows. All other
        // assertions above (consumer stopped, supervisor state, journal
        // semantics) are unchanged.
        let read_error = {
            let mut batch = Batch::new();
            batch
                .try_query("rows", Query::from("items"))
                .expect("rows query builds");
            follower
                .execute("app", &batch.build())
                .await
                .expect_err("quarantined read must be refused")
        };
        assert!(matches!(read_error, BatchError::ResyncRequired { .. }));
        assert_eq!(read_error.code(), Some("resync_required"));
        supervisor.stop_all().await;
        // Apply the actual payload delivered alongside the explicit GAP via
        // the receipt-only batch entry, then persist its leader bookmark as a
        // v3 record to model a follower caught up through H.
        let seeded = open(None).await;
        let outcome =
            apply_replicated_batch(repo(&seeded).core(), &events, 0, ApplyPolicy::default())
                .await
                .unwrap();
        assert!(matches!(outcome, ApplyOutcome::Applied { .. }));
        let info = repo(&seeded).tx_info_store().await.unwrap();
        save_bookmark_v3(
            &info,
            &BookmarkV3 {
                fence: None,
                bookmark: h,
                clean_through: None,
                outstanding_receipt: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(repo(&seeded).replication_bookmark().await.unwrap(), h);
        assert_eq!(rows(&seeded).await, rows(&leader).await);

        // The source's certified gap ends at H; H+1 and later pulls are valid.
        let later = write(&leader, "after-gap").await;
        assert!(later > h);
        run_until_bookmark(&seeded, &leader, later).await;
        assert_eq!(repo(&seeded).replication_bookmark().await.unwrap(), later);
        assert_eq!(rows(&seeded).await, rows(&leader).await);

        // A fresh bookmark remains rejected despite the complete journal.
        let fresh = open(None).await;
        assert!(matches!(
            run(&fresh, &leader).await,
            Err(ReplError::JournalGap { .. }),
        ));
        assert!(rows(&fresh).await.is_empty());

        // A separately rebuilt lineage is gap-free and replays from zero.
        let rebuilt = open(None).await;
        let authoritative = rows(&leader).await;
        let mut import = Batch::new();
        import.transactional();
        let (seed_resolver, seed_scope) = field_scope(&rebuilt, "app", "main", &["id", "v"]).await;
        import.scopes([seed_scope]);
        let seed_rows: Vec<shamir_query_builder::write::Doc> = authoritative
            .iter()
            .map(|row| {
                let mut seed_doc = doc_builder();
                for (key, value) in row.as_object().expect("seed row is a map") {
                    let fv = query_value_to_filter_value(value)
                        .unwrap_or_else(|| panic!("seed value {key:?} lowers"));
                    seed_doc = seed_doc.set(key, fv).expect("seed doc set");
                }
                seed_doc
            })
            .collect();
        import
            .try_insert(
                "seed",
                insert("items").rows(seed_rows),
                seed_resolver.as_ref(),
            )
            .expect("seed insert lowers through the dictionary scope");
        let response = rebuilt.execute("app", &import.build()).await.unwrap();
        assert!(!response.results.is_empty(), "{response:?}");
        let rebuilt_head = repo(&rebuilt).current_commit_version().await.unwrap();
        let journal = repo(&rebuilt).read_changelog_bounded(1, 100).await.unwrap();
        assert!(journal.confirmed, "rebuilt journal must confirm its prefix");
        assert_eq!(journal.bound, rebuilt_head);
        let replay = open(None).await;
        run_until_bookmark(&replay, &rebuilt, rebuilt_head).await;
        assert_eq!(
            repo(&replay).replication_bookmark().await.unwrap(),
            rebuilt_head
        );
        assert_eq!(rows(&replay).await, authoritative);
    });
    drop(rt);
}

#[test]
fn clean_reopen_allows_follower_at_head() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leader");
    let rt = runtime();
    let h = block_on_boxed(&rt, async {
        let leader = open(Some(&path)).await;
        let h = write(&leader, "clean").await;
        repo(&leader)
            .shutdown_clean(Duration::from_secs(30))
            .await
            .unwrap();
        h
    });
    drop(rt);

    let rt = runtime();
    block_on_boxed(&rt, async {
        let leader = open(Some(&path)).await;
        assert_eq!(
            repo(&leader)
                .read_changelog_from(1, 100)
                .await
                .unwrap()
                .gap_at,
            None
        );
        let follower = open(None).await;
        run_until_bookmark(&follower, &leader, h).await;
        assert_eq!(repo(&follower).replication_bookmark().await.unwrap(), h);
        assert_eq!(rows(&follower).await, rows(&leader).await);
        let source = InProcessReplSource::new(leader.clone());
        let reply = source.pull("app", "main", h + 1, 100, None).await.unwrap();
        let ReplResponse::Pull { events, gap_at, .. } = reply else {
            panic!("expected head pull: {reply:?}");
        };
        assert_eq!(gap_at, None);
        let events: Vec<ReplicatedEvent> = pull_body_events(&events);
        assert!(events.is_empty(), "head pull must contain no events");
        assert_eq!(repo(&follower).replication_bookmark().await.unwrap(), h);
    });
    drop(rt);
}

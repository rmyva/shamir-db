//! A source table dropped and created again: the replica stops instead of
//! putting the new table's rows into the one it holds, and resumes once the
//! operator re-creates it. A source that names no table incarnation is applied
//! by table name, as before. A replica upgraded with its source records what it
//! follows at the first contact and says which of its tables it takes on trust.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use shamir_db::access::{principal64_from_username, Actor};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{alter_subscription, create_index};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::wire::replicated::ReplicatedEvent as WireReplicatedEvent;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::test_support::field_scope;
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;
use crate::replication::supervisor::{ReplSourceFactory, Subscription, SubscriptionSupervisor};

use super::{
    alter, bookmark, build_db, create_profile_and_subscription, sub_state, wait_for_sub_state,
};

/// A source built before Hello listed tables and events carried incarnations
/// and a dictionary.
struct OlderSource(InProcessReplSource);

#[async_trait]
impl ReplSource for OlderSource {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        let mut reply = self.0.hello(node).await?;
        if let ReplResponse::Hello { repos, .. } = &mut reply {
            repos.iter_mut().for_each(|repo| repo.tables.clear());
        }
        Ok(reply)
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        let mut reply = self.0.pull(db, repo, from, limit, wait).await?;
        if let ReplResponse::Pull { events, .. } = &mut reply {
            let mut decoded: Vec<WireReplicatedEvent> =
                wire_decode(events).map_err(|error| ReplError::Decode(error.to_string()))?;
            for event in &mut decoded {
                event.dictionary = None;
                for change in &mut event.changes {
                    change.incarnation = None;
                }
            }
            *events =
                wire_encode(&decoded).map_err(|error| ReplError::Decode(error.to_string()))?;
        }
        Ok(reply)
    }
}

/// A current source that counts the pulls it was asked for.
struct CountingSource(InProcessReplSource, Arc<AtomicUsize>);

#[async_trait]
impl ReplSource for CountingSource {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        self.0.hello(node).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        self.1.fetch_add(1, Ordering::AcqRel);
        self.0.pull(db, repo, from, limit, wait).await
    }
}

/// A current source whose first Hello is lost.
struct FirstHelloLost {
    source: InProcessReplSource,
    hellos: Arc<AtomicUsize>,
    pulls: Arc<AtomicUsize>,
}

#[async_trait]
impl ReplSource for FirstHelloLost {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        if self.hellos.fetch_add(1, Ordering::AcqRel) == 0 {
            return Err(ReplError::Transport("hello lost".into()));
        }
        self.source.hello(node).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        self.pulls.fetch_add(1, Ordering::AcqRel);
        self.source.pull(db, repo, from, limit, wait).await
    }
}

fn owner() -> Actor {
    Actor::User(principal64_from_username("alice"))
}

async fn put(db: &ShamirDb, key: &str) {
    let (resolver, scope) = field_scope(db, "app", "main", &["id"]).await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.transactional();
    batch.scopes([scope]);
    batch
        .try_insert(
            "put",
            insert("items").row(doc! { "id" => key }),
            resolver.as_ref(),
        )
        .expect("insert lowers through the dictionary scope");
    let response = db
        .execute_as(owner(), "app", &batch.build())
        .await
        .expect("fixture write");
    assert!(!response.results.is_empty(), "write failed: {response:?}");
}

/// The record ids `items` serves.
async fn item_ids(db: &ShamirDb) -> BTreeSet<String> {
    let (resolver, scope) = field_scope(db, "app", "main", &["id"]).await;
    let mut batch = Batch::new();
    batch.id(2);
    batch.scopes([scope]);
    let handle = batch
        .try_query("rows", Query::from("items").with_scope(resolver))
        .expect("query registers");
    let response = db
        .execute_as(owner(), "app", &batch.build())
        .await
        .expect("fixture read");
    response.results[&OpSlot(handle.slot())]
        .records
        .iter()
        .map(|record| match record {
            QueryRecord::Full(_, Some(id)) => id.to_string(),
            other => panic!("row carries no record id: {other:?}"),
        })
        .collect()
}

async fn recreate_items(db: &ShamirDb) {
    db.drop_table("app", "main", "items")
        .await
        .expect("drop table");
    db.add_table_as("app", "main", "items", false, owner())
        .await
        .expect("create table");
}

async fn wait_for_ids(db: &ShamirDb, expected: &BTreeSet<String>) {
    for _ in 0..300 {
        if &item_ids(db).await == expected {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(&item_ids(db).await, expected);
}

async fn status_message(db: &ShamirDb) -> String {
    read_status(db)
        .await
        .expect("a stopped subscription says why")
}

async fn read_status(db: &ShamirDb) -> Option<String> {
    let table = db.system_store().subscriptions_table().await.unwrap();
    let refs = shamir_db::types::common::new_map();
    let ctx = table
        .info_store_read_view()
        .filter_context(&refs)
        .await
        .unwrap();
    let query = shamir_db::query::read::ReadQuery::new("subscriptions");
    let result = table.read(&query, &ctx).await.unwrap();
    let row = result.records[0].as_value().into_owned();
    row.get("status_message")
        .and_then(|value| value.as_str())
        .map(String::from)
}

fn supervisor(
    follower: &Arc<ShamirDb>,
    source: impl Fn() -> Arc<dyn ReplSource> + Send + Sync + 'static,
) -> SubscriptionSupervisor {
    let factory: ReplSourceFactory = Arc::new(move |_: &Subscription| source());
    SubscriptionSupervisor::new(Arc::clone(follower), factory, "follower-1").with_poll_wait_ms(20)
}

#[tokio::test]
async fn a_replaced_source_table_stops_the_replica_until_it_is_recreated() {
    let leader = build_db().await;
    put(&leader, "old-1").await;
    put(&leader, "old-2").await;
    let old = item_ids(&leader).await;

    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let source_db = Arc::clone(&leader);
    let sup = supervisor(&follower, move || {
        Arc::new(InProcessReplSource::new((*source_db).clone()))
    });
    sup.reconcile().await;
    wait_for_ids(&follower, &old).await;

    recreate_items(&leader).await;
    put(&leader, "new-1").await;
    put(&leader, "new-2").await;
    let new = item_ids(&leader).await;

    wait_for_sub_state(&follower, "table_replaced").await;
    assert_eq!(item_ids(&follower).await, old, "two tables were mixed");
    let message = status_message(&follower).await;
    assert!(
        message.contains("table 'items' was replaced")
            && message.contains("Drop and re-create 'items'"),
        "{message}"
    );
    let stopped_at = bookmark(&follower).await;

    // Resuming without the fix stops again, with nothing applied.
    alter(
        &follower,
        alter_subscription("sub_a").resume().build().unwrap(),
    )
    .await;
    sup.notify_changed().await;
    wait_for_sub_state(&follower, "table_replaced").await;
    assert_eq!(item_ids(&follower).await, old);
    assert_eq!(bookmark(&follower).await, stopped_at);

    recreate_items(&follower).await;
    assert!(item_ids(&follower).await.is_empty());
    alter(
        &follower,
        alter_subscription("sub_a").resume().build().unwrap(),
    )
    .await;
    sup.notify_changed().await;
    wait_for_ids(&follower, &new).await;
    assert_eq!(
        sub_state(&follower, "sub_a").await.as_deref(),
        Some("active")
    );
    sup.stop_all().await;
}

#[tokio::test]
async fn a_source_without_incarnations_is_applied_by_table_name() {
    let leader = build_db().await;
    put(&leader, "old-1").await;
    let old = item_ids(&leader).await;

    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let source_db = Arc::clone(&leader);
    let sup = supervisor(&follower, move || {
        Arc::new(OlderSource(InProcessReplSource::new((*source_db).clone())))
    });
    sup.reconcile().await;
    wait_for_ids(&follower, &old).await;

    recreate_items(&leader).await;
    put(&leader, "new-1").await;
    let mut both = item_ids(&leader).await;
    both.extend(old);

    wait_for_ids(&follower, &both).await;
    assert_eq!(
        sub_state(&follower, "sub_a").await.as_deref(),
        Some("active")
    );
    sup.stop_all().await;
}

#[tokio::test]
async fn an_upgraded_replica_records_its_tables_before_any_change_of_them() {
    let leader = build_db().await;
    put(&leader, "old-1").await;
    let old = item_ids(&leader).await;

    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let source_db = Arc::clone(&leader);
    let older = supervisor(&follower, move || {
        Arc::new(OlderSource(InProcessReplSource::new((*source_db).clone())))
    });
    older.reconcile().await;
    wait_for_ids(&follower, &old).await;
    older.stop_all().await;

    // Upgraded: caught up, so the first reply is enough to record.
    let pulls = Arc::new(AtomicUsize::new(0));
    let (source_db, counted) = (Arc::clone(&leader), Arc::clone(&pulls));
    let sup = supervisor(&follower, move || {
        Arc::new(CountingSource(
            InProcessReplSource::new((*source_db).clone()),
            Arc::clone(&counted),
        ))
    });
    sup.reconcile().await;
    for _ in 0..300 {
        if pulls.load(Ordering::Acquire) >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(pulls.load(Ordering::Acquire) >= 2, "the loop is pulling");

    // The old table gets no further change before it is replaced.
    recreate_items(&leader).await;
    put(&leader, "new-1").await;
    wait_for_sub_state(&follower, "table_replaced").await;
    assert_eq!(item_ids(&follower).await, old, "two tables were mixed");
    sup.stop_all().await;
}

/// A follower of `leader` that holds its rows and records nothing about the
/// tables, as one built before incarnations did.
async fn upgraded_follower(leader: &Arc<ShamirDb>) -> Arc<ShamirDb> {
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let source_db = Arc::clone(leader);
    let older = supervisor(&follower, move || {
        Arc::new(OlderSource(InProcessReplSource::new((*source_db).clone())))
    });
    older.reconcile().await;
    wait_for_ids(&follower, &item_ids(leader).await).await;
    older.stop_all().await;
    follower
}

// The replacement leaves no change of the earlier table to read, so it cannot
// be told from none: the status has to say what is taken on trust.
#[tokio::test]
async fn an_upgraded_replica_says_which_tables_it_takes_on_trust() {
    let leader = build_db().await;
    put(&leader, "old-1").await;
    let old = item_ids(&leader).await;
    let follower = upgraded_follower(&leader).await;

    recreate_items(&leader).await;
    put(&leader, "new-1").await;
    let mut both = item_ids(&leader).await;
    both.extend(old);

    let source_db = Arc::clone(&leader);
    let sup = supervisor(&follower, move || {
        Arc::new(InProcessReplSource::new((*source_db).clone()))
    });
    sup.reconcile().await;
    wait_for_ids(&follower, &both).await;

    let mut status = None;
    for _ in 0..300 {
        status = read_status(&follower).await;
        if status
            .as_deref()
            .is_some_and(|s| s.contains("replica tables"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let status = status.expect("the status says what is taken on trust");
    assert!(
        status.contains("replica tables 'items'") && status.contains("cannot be detected"),
        "{status}"
    );
    assert_eq!(
        sub_state(&follower, "sub_a").await.as_deref(),
        Some("active")
    );
    sup.stop_all().await;
}

/// Waits for the status to name `items` as taken on trust.
async fn wait_for_trust_note(db: &ShamirDb) {
    let mut status = None;
    for _ in 0..300 {
        status = read_status(db).await;
        if status
            .as_deref()
            .is_some_and(|s| s.contains("replica tables 'items'"))
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the status does not say what is taken on trust: {status:?}");
}

async fn binding_generation(db: &ShamirDb) -> u64 {
    let table = db.system_store().subscriptions_table().await.unwrap();
    let refs = shamir_db::types::common::new_map();
    let ctx = table
        .info_store_read_view()
        .filter_context(&refs)
        .await
        .unwrap();
    let query = shamir_db::query::read::ReadQuery::new("subscriptions");
    let result = table.read(&query, &ctx).await.unwrap();
    let row = result.records[0].as_value().into_owned();
    row.get("binding_generation")
        .and_then(|value| value.as_u64())
        .expect("the row has its generation")
}

// The first run records the table, so a later one finds a record like any
// other: only what was noted with it can keep the status saying so.
#[tokio::test]
async fn what_was_taken_on_trust_is_still_said_after_a_restart() {
    let leader = build_db().await;
    put(&leader, "old-1").await;
    let follower = upgraded_follower(&leader).await;
    put(&leader, "old-2").await;
    let rows = item_ids(&leader).await;

    let current = || {
        let source_db = Arc::clone(&leader);
        supervisor(&follower, move || {
            Arc::new(InProcessReplSource::new((*source_db).clone()))
        })
    };
    let first = current();
    first.reconcile().await;
    wait_for_ids(&follower, &rows).await;
    wait_for_trust_note(&follower).await;
    first.stop_all().await;

    let generation = binding_generation(&follower).await;
    follower
        .set_subscription_status_message("sub_a", "cleared", generation)
        .await
        .expect("clear the status");
    let second = current();
    second.reconcile().await;
    wait_for_trust_note(&follower).await;
    second.stop_all().await;
}

#[tokio::test]
async fn a_hello_that_failed_at_start_is_asked_again() {
    let leader = build_db().await;
    put(&leader, "old-1").await;
    let old = item_ids(&leader).await;
    let follower = upgraded_follower(&leader).await;

    let hellos = Arc::new(AtomicUsize::new(0));
    let pulls = Arc::new(AtomicUsize::new(0));
    let (source_db, asked, counted) =
        (Arc::clone(&leader), Arc::clone(&hellos), Arc::clone(&pulls));
    let sup = supervisor(&follower, move || {
        Arc::new(FirstHelloLost {
            source: InProcessReplSource::new((*source_db).clone()),
            hellos: Arc::clone(&asked),
            pulls: Arc::clone(&counted),
        })
    });
    sup.reconcile().await;
    // The second iteration asks again and records the listing.
    for _ in 0..300 {
        if pulls.load(Ordering::Acquire) >= 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(pulls.load(Ordering::Acquire) >= 3, "the loop is pulling");

    recreate_items(&leader).await;
    put(&leader, "new-1").await;
    wait_for_sub_state(&follower, "table_replaced").await;
    assert_eq!(item_ids(&follower).await, old, "two tables were mixed");
    assert_eq!(hellos.load(Ordering::Acquire), 2);
    sup.stop_all().await;
}

async fn items_table_index(db: &ShamirDb, create: bool) {
    let table = db
        .get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo")
        .get_table("items")
        .await
        .expect("table");
    if create {
        table.create_index("by_id", &["id"]).await.expect("index");
    } else {
        assert!(table.drop_index("by_id", None).await.expect("drop index"));
    }
}

#[tokio::test]
async fn an_event_refused_for_the_schema_stops_without_quarantine() {
    let leader = build_db().await;
    put(&leader, "row-1").await;

    let follower = build_db().await;
    // The index predates the subscription, so creating it is allowed.
    field_scope(&follower, "app", "main", &["id"]).await;
    items_table_index(&follower, true).await;
    create_profile_and_subscription(&follower).await;
    let source_db = Arc::clone(&leader);
    let sup = supervisor(&follower, move || {
        Arc::new(InProcessReplSource::new((*source_db).clone()))
    });
    sup.reconcile().await;

    wait_for_sub_state(&follower, "schema_refused").await;
    let message = status_message(&follower).await;
    assert!(
        message.contains("table 'items'") && message.contains("index 'by_id'"),
        "{message}"
    );
    // Not quarantined: reads are served.
    assert!(item_ids(&follower).await.is_empty());
    assert_eq!(bookmark(&follower).await, 0);

    items_table_index(&follower, false).await;
    alter(
        &follower,
        alter_subscription("sub_a").resume().build().unwrap(),
    )
    .await;
    sup.notify_changed().await;
    wait_for_ids(&follower, &item_ids(&leader).await).await;
    sup.stop_all().await;
}

#[tokio::test]
async fn create_index_is_refused_on_a_subscribed_repository() {
    async fn index_batch(db: &ShamirDb) -> Batch {
        let (resolver, scope) = field_scope(db, "app", "main", &["id"]).await;
        let mut batch = Batch::new();
        batch.id(3);
        batch.scopes([scope]);
        batch.create_index(
            "index",
            create_index("by_id", "items")
                .repo("main")
                .field("id")
                .build(&*resolver)
                .expect("index op"),
        );
        batch
    }

    let plain = build_db().await;
    let batch = index_batch(&plain).await;
    plain
        .execute_as(owner(), "app", &batch.build())
        .await
        .expect("a repository without a subscription takes the index");

    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let batch = index_batch(&follower).await;
    let error = follower
        .execute_as(owner(), "app", &batch.build())
        .await
        .expect_err("an index on a replicated table is refused");
    let error = format!("{error:?}");
    assert!(error.contains("replication_destination_bound"), "{error}");
}

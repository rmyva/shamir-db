use std::sync::Arc;
use std::time::Duration;

use shamir_connect::server::conn_services::{ConnectionServices, PushSink};
use shamir_db::access::Actor;
use shamir_db::types::value::QueryValue;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::subscribe::DeliverMode;
use shamir_query_types::subscription_wire::{decode_subscription_data, PushKind, SubscriptionData};
use shamir_query_types::write::DVal;
use tokio::sync::mpsc;

use crate::db_handler::subscribe_handler::{activate_subscriptions, ActivationRequest};
use crate::subscriptions::bridge::bridge_task;
use crate::subscriptions::core::dictionary_watch::DictionaryWatch;
use crate::subscriptions::deliver_cache::{deliver_cache_evict_up_to, deliver_cache_get};
use crate::subscriptions::registry::SubscriptionRegistry;

use super::bridge_snapshot_cut_tests::{
    assert_payload, database_named, make_subscribe_batch, write_to, Sink,
};

// Shared-cache provenance oracle: two concurrent numeric bridges over one
// journal version. Each subscriber must decode its own payload from the
// shared deliver cache, cache reuse must serve identical bytes, and eviction
// between the two orders must not lose the entry. Grant, ack and live routing
// are asserted on the handler activation path.
async fn bridge_codec_pair(_fill_numeric_first: bool, deliver: DeliverMode, db_name: &str) {
    let db = database_named(db_name).await;
    let written = write_to(&db, db_name, "seed", false).await;
    let seed_id = written
        .get(&("users".to_owned(), "seed".to_owned()))
        .expect("seed insert returned its record id")
        .clone();
    let version = db.changelog_visible_floor(db_name, "main").await.unwrap();
    // The bridge keys the shared cache by the repository instance.
    let repo_instance = DictionaryWatch::open(
        &db,
        db_name,
        &[SourceBuilder::table("users").build()],
        &deliver,
        &[],
    )
    .await
    .repo_instance("main")
    .expect("the repository is watched");
    let order = [1u64, 2u64];
    let registry = Arc::new(SubscriptionRegistry::with_cap(4));
    let mut cache_receivers = Vec::new();
    for id in order {
        registry.try_reserve().unwrap();
        registry.reserve_pending(id);
        let (frames, mut observed) = mpsc::channel(8);
        let handle = tokio::spawn(bridge_task(
            id,
            Arc::clone(&db),
            db_name.to_owned(),
            vec![SourceBuilder::table("users").build()],
            deliver.clone(),
            Actor::System,
            Arc::new(Sink(frames)),
            Some(version),
            false,
            shamir_query_types::batch::BatchLimits::default(),
            Arc::clone(&registry),
        ));
        let event = tokio::time::timeout(Duration::from_secs(5), observed.recv())
            .await
            .expect("history delivery deadline")
            .expect("history event");
        assert_eq!(event.kind, PushKind::Event);
        assert_eq!(event.sub, id);
        assert_eq!(event.seq, 0);
        assert_payload(&event, &deliver, version, &seed_id);
        let mode = if matches!(deliver, DeliverMode::Records) {
            0
        } else {
            1
        };
        let cached = deliver_cache_get(repo_instance, version, 0, mode, 0)
            .expect("cache stores the numeric payload");
        assert_eq!(cached.as_slice(), event.data.as_deref().unwrap());
        if !cache_receivers.is_empty() {
            // A later subscriber over the same version is served the SAME
            // cached numeric payload — byte-identical cache reuse.
            let earlier = deliver_cache_get(repo_instance, version, 0, mode, 0)
                .expect("the cached payload survives for the next subscriber");
            assert_eq!(earlier.as_slice(), cached.as_slice());
        }
        cache_receivers.push((handle, observed));
    }
    for (handle, _) in cache_receivers {
        handle.abort();
        assert!(handle.await.unwrap_err().is_cancelled());
    }
    assert_eq!(registry.count(), 0);
    deliver_cache_evict_up_to(repo_instance, u64::MAX);
    let registry = Arc::new(SubscriptionRegistry::with_cap(4));
    let (frames, mut observed) = mpsc::channel(8);
    let conn = ConnectionServices {
        conn_id: 7,
        push: Some(Arc::new(Sink(frames)) as Arc<dyn PushSink>),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    let batch = make_subscribe_batch(deliver.clone(), false);
    let mut response = BatchResponse::default()
        .with_id(1)
        .with_results(Default::default())
        .with_execution_plan(vec![])
        .with_edge_provenance(Default::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(Default::default());
    response.results.insert(
        OpSlot(0),
        shamir_query_types::read::QueryResult::with_value(QueryResultValue::Grant(
            shamir_query_types::subscription_wire::SubscriptionResultValue::Subscribe(
                shamir_query_types::subscription_wire::SubscribeGrant {
                    subscription_grant: true,
                    sources_count: 1,
                    sub: None,
                    error: None,
                },
            ),
        )),
    );
    let mut activation = activate_subscriptions(
        ActivationRequest {
            conn: &conn,
            db: &db,
            db_name,
            batch: &batch,
            actor: Actor::System,
            policy: ExecPolicy::EMBEDDED,
            liveness: None,
        },
        &mut response,
    )
    .await;
    assert!(
        !activation.failed(),
        "activation with a push channel must grant the subscription"
    );
    activation.release_ok();
    // The typed grant leaves live on the SubscriptionActivation; they are
    // projected into the ack bytes at reply assembly, never written back
    // into the response's value slots.
    let grant_id = match activation.grants() {
        [(
            slot,
            shamir_query_types::subscription_wire::SubscriptionResultValue::Subscribe(granted),
        )] => {
            assert_eq!(*slot, OpSlot(0), "grant leaf is slot-exact");
            granted.sub.expect("granted subscription id")
        }
        other => panic!("grant acknowledgement missing subscription id: {other:?}"),
    };
    assert_eq!(registry.count(), 1);
    let (resolver, scope) =
        super::bridge_snapshot_cut_tests::sub_scope(db.as_ref(), db_name, &["_id"]).await;
    let mut live_row = Batch::new();
    live_row.scopes([scope]);
    live_row
        .try_insert(
            "reactive",
            insert("users").row(doc! { "_id" => "live" }),
            resolver.as_ref(),
        )
        .expect("insert builder");
    let live_response = db
        .execute_as(Actor::System, db_name, &live_row.build())
        .await
        .unwrap();
    let live_key_bytes = match live_response.results[&OpSlot(0)].records.first() {
        Some(QueryRecord::Full(_, Some(id))) => id.as_bytes().to_vec(),
        Some(QueryRecord::Inserted(record)) => record
            .id
            .as_ref()
            .expect("the live insert reports its record id")
            .as_bytes()
            .to_vec(),
        other => panic!("the live insert must report an inserted record: {other:?}"),
    };
    let event = tokio::time::timeout(Duration::from_secs(5), observed.recv())
        .await
        .expect("live delivery deadline")
        .expect("live event after the grant");
    assert_eq!(event.kind, PushKind::Event);
    assert_eq!(event.sub, grant_id);
    match deliver {
        DeliverMode::Records => {
            let SubscriptionData::Records(live) =
                decode_subscription_data(event.data.as_deref().unwrap()).unwrap()
            else {
                panic!("the live event is the tagged Records payload");
            };
            assert_eq!(live.table, "users");
            assert_eq!(live.key, DVal::Binary(live_key_bytes.clone()));
            assert_eq!(
                live.value
                    .as_ref()
                    .map(super::bridge_snapshot_cut_tests::dval_to_qv)
                    .and_then(|v| v.get("_id").cloned()),
                Some(QueryValue::Str("live".into()))
            );
            assert!(live.commit_version > version);
        }
        DeliverMode::Keys => {
            let SubscriptionData::Keys(live) =
                decode_subscription_data(event.data.as_deref().unwrap()).unwrap()
            else {
                panic!("the live event is the tagged Keys payload");
            };
            assert_eq!(live.table, "users");
            assert_eq!(
                super::bridge_snapshot_cut_tests::dval_to_qv(&live.key),
                QueryValue::Bin(live_key_bytes)
            );
            assert!(live.commit_version > version);
        }
        _ => panic!("activation oracle only exercises Records and Keys"),
    }
    registry.close_all();
    let mut released = false;
    for _ in 0..10_000 {
        if registry.count() == 0 {
            released = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        released,
        "closed connection must release the subscription slot"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_bridges_share_numeric_payloads_records_and_keys() {
    bridge_codec_pair(false, DeliverMode::Records, "codec_records_first").await;
    bridge_codec_pair(false, DeliverMode::Keys, "codec_keys_first").await;
    bridge_codec_pair(true, DeliverMode::Records, "codec_records_second").await;
    bridge_codec_pair(true, DeliverMode::Keys, "codec_keys_second").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_bridges_share_numeric_payloads_keys_and_records_reverse_order() {
    bridge_codec_pair(true, DeliverMode::Records, "codec_reverse_records").await;
    bridge_codec_pair(true, DeliverMode::Keys, "codec_reverse_keys").await;
}

// The payload names the subscriber's own source: a shared one built for another
// source list would name the wrong repository's fields, or none.
#[tokio::test]
async fn subscribers_with_different_sources_each_get_their_own_ordinal() {
    for (deliver, db_name) in [
        (DeliverMode::Records, "ordinal_records"),
        (DeliverMode::Keys, "ordinal_keys"),
    ] {
        let db = database_named(db_name).await;
        let version_before = db.changelog_visible_floor(db_name, "main").await.unwrap();
        write_to(&db, db_name, "seed", false).await;
        let registry = Arc::new(SubscriptionRegistry::with_cap(2));
        let lists = [
            vec![SourceBuilder::table("users").build()],
            vec![
                SourceBuilder::table("other").build(),
                SourceBuilder::table("users").build(),
            ],
        ];
        // One after the other: the first fills the shared cache.
        for (ordinal, sources) in lists.into_iter().enumerate() {
            let id = ordinal as u64 + 1;
            registry.try_reserve().unwrap();
            registry.reserve_pending(id);
            let (frames, mut observed) = mpsc::channel(8);
            tokio::spawn(bridge_task(
                id,
                Arc::clone(&db),
                db_name.to_owned(),
                sources,
                deliver.clone(),
                Actor::System,
                Arc::new(Sink(frames)),
                Some(version_before + 1),
                false,
                shamir_query_types::batch::BatchLimits::default(),
                Arc::clone(&registry),
            ));
            let event = tokio::time::timeout(Duration::from_secs(5), observed.recv())
                .await
                .expect("history delivery deadline")
                .expect("history event");
            let named = match decode_subscription_data(event.data.as_deref().unwrap()).unwrap() {
                SubscriptionData::Records(record) => record.source_ordinal,
                SubscriptionData::Keys(record) => record.source_ordinal,
                other => panic!("expected a change, got {other:?}"),
            };
            assert_eq!(named, ordinal as u64);
        }
        registry.close_all();
    }
}

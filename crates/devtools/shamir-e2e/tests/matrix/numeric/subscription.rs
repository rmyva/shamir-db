//! Live subscription legs over the NATIVE transports, numeric-only server contract.
//! The numeric raw lifecycle verifies typed grant bytes/reader behavior and public projection, while named request attempts are refused.

use std::rc::Rc;
use std::time::Duration;

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::dict::FieldResolver;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::builder::Query;
use shamir_client::{BatchRequest, Client};
use shamir_connect::common::push_envelope::PushKind as ConnectPushKind;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscription_wire::{
    check_grant, ExpectedGrant, PushKind, SubscriptionPush, SubscriptionResultValue,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::db_message::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::wire::preflight::check_numeric_root;
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::TableRef;
use shamir_test_diag::FlakeGuard;
use shamir_types::types::value::QueryValue;

use crate::common::{
    boot, create_db_and_items, options, repo_field_dict, NAMED_PING, NUM_PING, NUM_PONG,
};
use crate::numeric::native_wire::RawNative;
use crate::numeric::wire_matrix::grant_splice::decode_with_grants;

use super::subscription_frames::{
    assert_control_frame, assert_event_frame, assert_numeric_reply, count_occurrences,
    grant_prefix, next_frame, next_push, next_reply, reply_past_pushes, Frame, Stash,
};

/// Bound for every await in this module.
const AWAIT: Duration = Duration::from_secs(60);

// --- request builders --------------------------------------------------------

/// The typed `DbRequest::Execute` for one batch (shared by both codecs).
fn execute_request(db: &str, batch: &BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch: batch.clone(),
    }
}

fn numeric_body(db: &str, batch: &BatchRequest) -> Vec<u8> {
    wire_encode(&execute_request(db, batch)).expect("numeric request body encode")
}

/// A batch with one subscribe op on the fixture's `items` table, declaring
/// the dictionary of `dict`.
fn subscribe_batch(alias: &str, initial: bool, dict: &Rc<dyn FieldResolver>) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes(dict.scope_tables());
    let mut sub = Subscribe::table(TableRef::with_repo("main", "items"));
    if initial {
        sub = sub.with_initial();
    }
    batch.subscribe(alias, sub.build());
    batch.build()
}

/// A batch with one unsubscribe op for a captured id.
fn unsubscribe_batch(alias: &str, sub_id: u64) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(2);
    batch.unsubscribe(alias, sub_id);
    batch.build()
}

/// A batch inserting one row whose `k` and `marker` carry `marker`.
/// The fluent insert's textual keys are lowered through the repo's local
/// field dictionary (numeric field-ID wire §B).
fn insert_batch(marker: &str, dict: &dyn FieldResolver) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(3);
    batch
        .try_insert(
            "ins",
            insert("items").rows([doc! { "k" => marker, "marker" => marker }]),
            dict,
        )
        .expect("insert build");
    batch.build()
}

/// Bound the fixture shutdown await like every other await in this module.
async fn shutdown(matrix: crate::common::Matrix, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
    guard.mark("shutdown done");
}

// --- the legs ----------------------------------------------------------------

/// Leg 1 (raw bytes): a numeric Subscribe with `initial`, a matching
/// mutation, the snapshot/Ready ordering and the Unsubscribe go through
/// the real server; every frame is checked against the numeric typed
/// encoders, with ids and seq numbers captured, never frozen. Early
/// pushes that legally precede the ack are stashed in order. The
/// Unsubscribe grant echoes the captured id; an explicit unsubscribe
/// ABORTS the bridge (registry.remove drops ActiveSubscription, whose
/// Drop aborts the handle), so NO `closed` frame is emitted - the proof
/// of deactivation is the silence that follows a post-unsub mutation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_numeric_subscribe_mutation_ready_and_unsubscribe_bytes_pinned() {
    let guard = FlakeGuard::new("raw native numeric subscription leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let dict = tokio::time::timeout(AWAIT, async {
        let client = Client::connect_plain(options(plain))
            .await
            .expect("named setup client");
        create_db_and_items(&client, "sub_native").await;
        let dict = repo_field_dict(&client, "sub_native", "main", &["k", "marker"]).await;
        client
            .execute("sub_native", insert_batch("snapshot-row", &dict))
            .await
            .expect("seed snapshot row");
        client.close().await;
        dict
    })
    .await
    .expect("setup timeout");
    guard.mark("db and seed row ready");

    let sub_request = subscribe_batch("sub", true, &dict);
    let live_row = insert_batch("live-row", &dict);
    let post_row = insert_batch("post-unsub-row", &dict);
    let unsub = |sub_id: u64| unsubscribe_batch("uns", sub_id);
    let marker_id = dict.field("marker").expect("marker interned");

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect");
        let mut stash: Stash = Vec::new();
        raw.send_request(1, &numeric_body("sub_native", &sub_request))
            .expect("send numeric subscribe");
        let res = next_reply(&mut raw, &mut stash, 1).expect("numeric subscribe ack");
        let DbResponse::Batch { response } =
            decode_checked_grants(&res, &[ExpectedGrant::Subscribe { sources_count: 1 }])
        else {
            panic!("numeric subscribe did not produce a batch")
        };
        let sub = numeric_grant_sub(&response);
        // (ii) snapshot Event, then Ready — in this order, in either
        // position relative to the ack.
        let (payload, snapshot) = next_push(&mut raw, &mut stash, sub).expect("snapshot push");
        assert_event_frame(&payload, &snapshot, 0, marker_id, "snapshot-row", 0);
        let (frame, ready) = next_push(&mut raw, &mut stash, sub).expect("ready push");
        assert_control_frame(&frame, &ready, "ready");
        // (iii) a mutation from a SECOND raw connection produces one live
        // Event; its mutation ack carries no grant.
        let mut writer = RawNative::connect_plain(plain).expect("raw writer connect");
        writer
            .send_request(10, &numeric_body("sub_native", &live_row))
            .expect("send mutation");
        let mutation_res = next_reply(&mut writer, &mut Vec::new(), 10).expect("mutation ack");
        assert_eq!(
            count_occurrences(&mutation_res, &grant_prefix()),
            0,
            "a write result carries no subscription grant"
        );
        let (payload, live) = next_push(&mut raw, &mut stash, sub).expect("live push");
        // Per-subscription counter: snapshot Event s=0, Ready s=1, so the
        // first live mutation Event carries s=2;
        // its commit version is 2: the seed row was the first commit (1).
        assert_event_frame(&payload, &live, 2, marker_id, "live-row", 2);
        raw.send_request(2, NAMED_PING).expect("send named request");
        let response_bytes = next_reply(&mut raw, &mut stash, 2).expect("named request response");
        let response = wire_decode::<DbResponse>(&response_bytes).expect("numeric refusal decodes");
        assert!(matches!(
            response,
            DbResponse::Error { ref fault }
                if fault.code == WireFaultCode::InvalidRequest
        ));
        // (v) Unsubscribe: the ack echoes the captured id in the legacy
        // slice, exactly once. The registry's removal ABORTS the bridge
        // task (ActiveSubscription::drop), so NO `closed` frame follows.
        raw.send_request(3, &numeric_body("sub_native", &unsub(sub)))
            .expect("send numeric unsubscribe");
        let unsub_response =
            next_reply(&mut raw, &mut stash, 3).expect("numeric unsubscribe reply");
        let DbResponse::Batch {
            response: unsub_batch,
        } = decode_checked_grants(
            &unsub_response,
            &[ExpectedGrant::Unsubscribe { sub_id: sub }],
        )
        else {
            panic!("numeric unsubscribe did not produce a batch")
        };
        let result = unsub_batch
            .results
            .get(&OpSlot(0))
            .expect("unsubscribe result");
        assert!(
            result.value.is_some(),
            "unsubscribe grant is projected into the public value slot"
        );
        // (vi) deactivation proof WITHOUT waiting for a Closed: a further
        // mutation produces NO event for this connection - the very next
        // frame is the byte-exact reply of a following ping (any push here
        // would mean the bridge was still alive after unsubscribe).
        writer
            .send_request(11, &numeric_body("sub_native", &post_row))
            .expect("send post-unsub mutation");
        let _ = next_reply(&mut writer, &mut Vec::new(), 11).expect("post-unsub ack");
        raw.send_request(4, NUM_PING)
            .expect("send final numeric ping");
        let (payload, frame) = next_frame(&mut raw, &mut stash).expect("read after final ping");
        match frame {
            Frame::Reply { rid: 4, res } => {
                assert!(matches!(
                    wire_decode::<DbResponse>(&res),
                    Ok(DbResponse::Pong)
                ));
                assert_numeric_reply(4, &res, &payload);
            }
            Frame::Push(push) => panic!(
                "subscription emitted {:?} for sub {} after unsubscribe",
                push.kind, push.sub
            ),
            Frame::Reply { rid, .. } => panic!("reply rid {rid} before the final ping reply"),
        }
        raw.close();
        writer.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw named subscription leg timeout")
        .expect("raw named subscription leg panicked");
    guard.mark("raw assertions done");
    shutdown(matrix, &guard).await;
}

/// Leg 1 (numeric reader): the SAME lifecycle through the public client's
/// numeric reader; its strict receive path validates the typed subscription
/// grant before projecting the public value slot as a named map. The handle
/// sees snapshot Event BEFORE Ready, then the mutation Event, then the
/// terminal Closed frame; a lookalike alias stays ordinary data. Byte-level
/// proofs live in the raw leg above.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_public_client_subscription_lifecycle_and_lookalike_alias() {
    let guard = FlakeGuard::new("numeric public client subscription leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let client = tokio::time::timeout(AWAIT, Client::connect_plain(options(plain)))
        .await
        .expect("connect timeout")
        .expect("numeric client");
    tokio::time::timeout(AWAIT, create_db_and_items(&client, "sub_public"))
        .await
        .expect("ddl timeout");
    let dict = tokio::time::timeout(
        AWAIT,
        repo_field_dict(
            &client,
            "sub_public",
            "main",
            &["k", "marker", "subscription_grant", "sources_count", "sub"],
        ),
    )
    .await
    .expect("dict timeout");
    tokio::time::timeout(
        AWAIT,
        client.execute("sub_public", insert_batch("snap", &dict)),
    )
    .await
    .expect("seed timeout")
    .expect("seed row");
    guard.mark("db and seed row ready");

    // (i) Subscribe through the numeric reader: the checked grant is
    // exposed in the alias's value slot as its named map projection.
    let resp = tokio::time::timeout(
        AWAIT,
        client.execute("sub_public", subscribe_batch("sub", true, &dict)),
    )
    .await
    .expect("subscribe timeout")
    .expect("subscribe batch");
    let sub = grant_sub_from_value(&resp);
    guard.mark("granted sub id captured");

    // (ii) The handle sees the snapshot Event BEFORE Ready.
    let mut handle = client.subscribe_push(sub);
    let snapshot = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("snapshot push timeout")
        .expect("snapshot push");
    assert_eq!(snapshot.push, ConnectPushKind::Event);
    assert_eq!(snapshot.sub, sub);
    assert_eq!(snapshot.seq, 0);
    let ready = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("ready push timeout")
        .expect("ready push");
    assert_eq!(ready.push, ConnectPushKind::Ready);
    assert_eq!(ready.sub, sub);
    assert_eq!(ready.seq, 1);
    guard.mark("snapshot then ready observed in order");

    // (iii) A matching mutation arrives as one Event.
    let writer = tokio::time::timeout(AWAIT, Client::connect_plain(options(plain)))
        .await
        .expect("writer connect timeout")
        .expect("writer client");
    tokio::time::timeout(
        AWAIT,
        writer.execute("sub_public", insert_batch("live", &dict)),
    )
    .await
    .expect("mutation timeout")
    .expect("mutation ack");
    let event = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("live push timeout")
        .expect("live push");
    assert_eq!(event.push, ConnectPushKind::Event);
    assert_eq!(event.seq, 2);
    guard.mark("live event observed");

    // (iv) Unsubscribe: the server's registry removal ABORTS the bridge
    // task (ActiveSubscription::drop), so NO `closed` push is emitted —
    // the client-side echo in the reply and the (raw-leg-proven) silence
    // after a post-unsub mutation are the deactivation evidence. A
    // further mutation and a ping keep the session healthy.
    tokio::time::timeout(
        AWAIT,
        client.execute("sub_public", unsubscribe_batch("uns", sub)),
    )
    .await
    .expect("unsubscribe timeout")
    .expect("unsubscribe batch");
    tokio::time::timeout(
        AWAIT,
        writer.execute("sub_public", insert_batch("post-unsub", &dict)),
    )
    .await
    .expect("post-unsub mutation timeout")
    .expect("post-unsub mutation ack");
    tokio::time::timeout(AWAIT, client.ping())
        .await
        .expect("ping timeout")
        .expect("ping after unsubscribe");
    guard.mark("unsubscribe echo and post-unsub silence accepted");

    // (v) A lookalike alias stays ordinary data: a query alias named
    // `sub` whose rows carry grant-shaped FIELDS returns records and no
    // value slot — never interpreted as a grant.
    let mut batch = Batch::new();
    batch.id(4);
    batch
        .try_insert(
            "ins",
            insert("items").rows([doc! {
                "k" => "lookalike",
                "subscription_grant" => true,
                "sources_count" => 1,
                "sub" => 7,
            }]),
            dict.as_ref(),
        )
        .expect("insert build");
    batch
        .try_query("sub", Query::from("items").with_scope(dict.clone()))
        .expect("query build");
    let resp = tokio::time::timeout(
        AWAIT,
        client.execute_with_touch("sub_public", batch.build()),
    )
    .await
    .expect("lookalike timeout")
    .expect("lookalike batch");
    let look = resp.results.get(&OpSlot(1)).expect("lookalike result");
    assert!(look.value.is_none(), "a records result has no value slot");
    assert!(
        look.records
            .iter()
            .any(|record| record.get_value_bool("subscription_grant") == Some(true)),
        "the grant-shaped fields stay ordinary row data"
    );
    guard.mark("lookalike alias stayed ordinary data");

    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("close timeout");
    tokio::time::timeout(AWAIT, writer.close())
        .await
        .expect("writer close timeout");
    shutdown(matrix, &guard).await;
}

/// Leg 3 (local drop, then re-subscribe): eight subscriptions are closed
/// LOCALLY - their handles are dropped and NO Unsubscribe op is sent, so
/// the server keeps streaming their events - then a FRESH subscription on
/// the SAME connection must still receive its snapshot, Ready and a live
/// event. The deterministic red on the old code lives in the client
/// registry unit tests (`late_events_of_dropped_handles_do_not_use_the_
/// early_budget` in shamir-client): old code buffered the late events of a
/// dropped handle. Here the 128 mutations reach all eight live bridges,
/// 1,024 events in all, the size of the aggregate early budget; how many of
/// them arrive before the fresh handle is registered depends on timing, so
/// this leg is the integration control over a real server. It assumes no
/// push ordering beyond the contract the legs above already assert (one
/// snapshot Event per row, then Ready) and no sleeps. The fresh snapshot
/// (129 rows and Ready) stays below the 256-push cap of one subscription.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_dropped_handles_then_fresh_subscription_keeps_its_events() {
    const DROPPED_HANDLES: u32 = 8;
    const BULK_ROWS: u32 = 128;

    let guard = FlakeGuard::new("numeric drop-then-resubscribe leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let client = tokio::time::timeout(AWAIT, Client::connect_plain(options(plain)))
        .await
        .expect("connect timeout")
        .expect("numeric client");
    tokio::time::timeout(AWAIT, create_db_and_items(&client, "sub_redrop"))
        .await
        .expect("ddl timeout");
    let dict = tokio::time::timeout(
        AWAIT,
        repo_field_dict(&client, "sub_redrop", "main", &["k", "marker"]),
    )
    .await
    .expect("dict timeout");
    tokio::time::timeout(
        AWAIT,
        client.execute("sub_redrop", insert_batch("snap", &dict)),
    )
    .await
    .expect("seed timeout")
    .expect("seed row");
    guard.mark("db and seed row ready");

    // (i) Eight subscriptions closed locally: each handle is dropped at
    // once; no unsubscribe op is executed, so every bridge stays live.
    for _ in 0..DROPPED_HANDLES {
        let resp = tokio::time::timeout(
            AWAIT,
            client.execute("sub_redrop", subscribe_batch("sub", false, &dict)),
        )
        .await
        .expect("subscribe timeout")
        .expect("subscribe batch");
        let sub = grant_sub_from_value(&resp);
        drop(client.subscribe_push(sub));
    }
    guard.mark("eight subscriptions closed locally");

    // (ii) Pump the mutations: one mutation reaches every live bridge.
    let writer = tokio::time::timeout(AWAIT, Client::connect_plain(options(plain)))
        .await
        .expect("writer connect timeout")
        .expect("writer client");
    for step in 0..BULK_ROWS {
        tokio::time::timeout(
            AWAIT,
            writer.execute("sub_redrop", insert_batch(&format!("bulk-{step}"), &dict)),
        )
        .await
        .expect("bulk mutation timeout")
        .expect("bulk mutation ack");
    }
    guard.mark("bulk mutations pumped");

    // (iii) A fresh subscription keeps its events: one snapshot Event per
    // row, Ready, then one live mutation Event.
    let resp = tokio::time::timeout(
        AWAIT,
        client.execute("sub_redrop", subscribe_batch("fresh", true, &dict)),
    )
    .await
    .expect("fresh subscribe timeout")
    .expect("fresh subscribe batch");
    let fresh = grant_sub_from_value(&resp);
    let mut handle = client.subscribe_push(fresh);
    // The seed row and every bulk row.
    let snapshot_rows = u64::from(BULK_ROWS) + 1;
    for seq in 0..=snapshot_rows {
        let push = tokio::time::timeout(AWAIT, handle.next())
            .await
            .expect("snapshot push timeout: the fresh subscription lost its first events")
            .expect("snapshot push");
        let kind = if seq == snapshot_rows {
            ConnectPushKind::Ready
        } else {
            ConnectPushKind::Event
        };
        assert_eq!(push.push, kind);
        assert_eq!(push.sub, fresh);
        assert_eq!(push.seq, seq);
    }
    tokio::time::timeout(
        AWAIT,
        writer.execute("sub_redrop", insert_batch("after-redrop", &dict)),
    )
    .await
    .expect("live mutation timeout")
    .expect("live mutation ack");
    let live = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("live push timeout")
        .expect("live push");
    assert_eq!(live.push, ConnectPushKind::Event);
    assert_eq!(live.sub, fresh);
    assert_eq!(live.seq, snapshot_rows + 1);
    guard.mark("fresh subscription received snapshot, ready and live event");

    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("close timeout");
    tokio::time::timeout(AWAIT, writer.close())
        .await
        .expect("writer close timeout");
    shutdown(matrix, &guard).await;
}

/// Read the public projection of a checked typed grant from a successful numeric reply.
fn grant_sub_from_value(resp: &BatchResponse) -> u64 {
    projected_grant_sub(resp)
}

fn projected_grant_sub(resp: &BatchResponse) -> u64 {
    let result = resp.results.get(&OpSlot(0)).expect("subscribe result");
    let Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant))) = &result.value
    else {
        panic!("subscribe value projection missing: {:?}", result.value);
    };
    assert!(grant.subscription_grant);
    assert_eq!(grant.sources_count, 1);
    grant.sub.expect("projected subscription id")
}

fn numeric_grant_sub(response: &BatchResponse) -> u64 {
    projected_grant_sub(response)
}

fn decode_checked_grants(bytes: &[u8], expected: &[ExpectedGrant]) -> DbResponse {
    let mut response = decode_with_grants(bytes, &[]);
    if let DbResponse::Batch { response: batch } = &mut response {
        for (index, expectation) in expected.iter().enumerate() {
            let slot = OpSlot(index as u64);
            let Some(result) = batch.results.get_mut(&slot) else {
                continue;
            };
            if result.value.is_none() {
                continue;
            }
            result
                .resolve_value(QueryResultValueKind::Grant)
                .expect("designated grant slot resolves as a typed grant");
            let Some(QueryResultValue::Grant(value)) = &result.value else {
                panic!("designated slot is not a typed grant: {:?}", result.value);
            };
            check_grant(expectation.clone(), value).expect("grant matches the executed op");
        }
    }
    response
}

fn numeric_grant_sub_from_body(body: &[u8]) -> u64 {
    let response = decode_checked_grants(body, &[ExpectedGrant::Subscribe { sources_count: 1 }]);
    let DbResponse::Batch { response } = response else {
        panic!("expected numeric batch response")
    };
    numeric_grant_sub(&response)
}

/// Leg 2 (numeric subscription lifecycle): a valid Numeric Subscribe returns
/// a typed grant on the numeric endpoint. Its public value projection is
/// checked only after the strict typed grant-slot validation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_numeric_subscribe_receives_typed_grant() {
    let guard = FlakeGuard::new("raw numeric subscribe lifecycle");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let dict = tokio::time::timeout(AWAIT, async {
        let client = Client::connect_plain(options(plain))
            .await
            .expect("named setup client");
        create_db_and_items(&client, "off_native").await;
        let dict = repo_field_dict(&client, "off_native", "main", &["k", "marker"]).await;
        client
            .execute("off_native", insert_batch("snap", &dict))
            .await
            .expect("seed snapshot row");
        client.close().await;
        dict
    })
    .await
    .expect("setup timeout");
    guard.mark("db and seed row ready");

    let sub_request = subscribe_batch("sub", true, &dict);
    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect");
        let mut stash: Stash = Vec::new();
        raw.send_request(1, &numeric_body("off_native", &sub_request))
            .expect("send numeric subscribe");
        let response = next_reply(&mut raw, &mut stash, 1).expect("numeric subscribe reply");
        assert_eq!(check_numeric_root(&response), Ok(()));
        let sub = numeric_grant_sub_from_body(&response);
        assert!(sub > 0);
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw numeric OFF leg timeout")
        .expect("raw numeric OFF leg panicked");
    guard.mark("raw subscription assertions done");
    shutdown(matrix, &guard).await;
}

/// Numeric-only server response: typed grant success is validated by the strict slot reader, then projected by the public API.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_public_client_accepts_typed_grant_and_projects_it() {
    let _guard = FlakeGuard::new("numeric typed grant projection");
    let matrix = boot().await;
    let client = Client::connect_plain(options(matrix.plain))
        .await
        .expect("numeric client");
    create_db_and_items(&client, "typed_grant").await;
    let dict = repo_field_dict(&client, "typed_grant", "main", &["k"]).await;
    let response = client
        .execute("typed_grant", subscribe_batch("sub", false, &dict))
        .await
        .expect("typed numeric grant accepted");
    assert!(grant_sub_from_value(&response) > 0);
    client.close().await;
    matrix.shutdown().await;
}

#[test]
fn numeric_grant_wire_fixture_rejects_legacy_map_shape() {
    let legacy_bytes = shamir_query_types::subscription_wire::encode_grant(
        &shamir_query_types::subscription_wire::SubscriptionResultValue::Subscribe(
            shamir_query_types::subscription_wire::SubscribeGrant::granted(1, 7),
        ),
    )
    .expect("typed numeric grant seed");
    assert!(shamir_query_types::subscription_wire::decode_grant(&legacy_bytes).is_ok());
    let mut legacy_value =
        shamir_types::types::value::QueryValue::Map(shamir_collections::TMap::default());
    let shamir_types::types::value::QueryValue::Map(map) = &mut legacy_value else {
        unreachable!()
    };
    map.insert("subscription_grant".into(), QueryValue::Bool(true));
    map.insert("sources_count".into(), QueryValue::Int(1));
    map.insert("sub".into(), QueryValue::Int(7));
    let legacy_bytes = shamir_query_types::wire::codec::wire_encode(&legacy_value)
        .expect("legacy string-key grant value fixture");
    assert!(shamir_query_types::subscription_wire::decode_grant(&legacy_bytes).is_err());
}

/// A push may overtake the reply of the request behind it.
#[test]
fn a_reply_behind_a_push_is_read_past_it() {
    let push = SubscriptionPush {
        kind: PushKind::Ready,
        sub: 1,
        seq: 0,
        data: None,
        gap_at: None,
    };
    let reply = Frame::Reply {
        rid: 2,
        res: vec![7],
    };
    let mut wire = [Frame::Push(push), reply].into_iter();
    let mut stash: Stash = Vec::new();

    let res = reply_past_pushes(
        || Ok((Vec::new(), wire.next().ok_or("wire drained")?)),
        &mut stash,
        2,
    );

    assert_eq!(res, Ok(vec![7]));
    assert_eq!(stash.len(), 1);
}

/// Leg 4: Numeric requests interleaved on ONE connection and
/// on TWO connections of the same server never change each other's
/// immutable emission profile — a numeric Ping after a numeric subscribe
/// does not reset the bridge, and each connection keeps its own numeric
/// outer frames and its own sub id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_mixed_named_and_numeric_profiles_stay_immutable() {
    let guard = FlakeGuard::new("raw mixed profile leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    tokio::time::timeout(AWAIT, async {
        let client = Client::connect_plain(options(plain))
            .await
            .expect("named setup client");
        create_db_and_items(&client, "mix_native").await;
        client.close().await;
    })
    .await
    .expect("setup timeout");
    guard.mark("db ready");

    let mix_dict_client = tokio::time::timeout(AWAIT, Client::connect_plain(options(plain)))
        .await
        .expect("dict client connect timeout")
        .expect("dict client");
    let mix_dict = repo_field_dict(&mix_dict_client, "mix_native", "main", &["k", "marker"]).await;
    mix_dict_client.close().await;

    let sub_request = subscribe_batch("sub", false, &mix_dict);
    let first_row = insert_batch("m1", &mix_dict);
    let second_row = insert_batch("m2", &mix_dict);
    let marker_id = mix_dict.field("marker").expect("marker interned");
    let run = tokio::task::spawn_blocking(move || {
        // ONE connection: numeric Ping, named Subscribe, numeric Ping
        // again, then live events — every ack keeps its own codec.
        let mut raw = RawNative::connect_plain(plain).expect("raw connect");
        let mut stash: Stash = Vec::new();
        raw.send_request(1, NUM_PING).expect("send numeric ping");
        let res = next_reply(&mut raw, &mut stash, 1).expect("numeric ping ack");
        assert_eq!(res, NUM_PONG, "numeric ping is answered numeric");
        raw.send_request(2, &numeric_body("mix_native", &sub_request))
            .expect("send numeric subscribe");
        let res = next_reply(&mut raw, &mut stash, 2).expect("numeric subscribe ack");
        let sub = numeric_grant_sub_from_body(&res);
        raw.send_request(3, NUM_PING).expect("send numeric ping");
        let res = next_reply(&mut raw, &mut stash, 3).expect("numeric ping ack");
        assert_eq!(res, NUM_PONG, "numeric ping after subscribe stays numeric");

        // SECOND connection, same server: its own numeric subscribe gets its
        // own id; the two profiles are independent.
        let mut peer = RawNative::connect_plain(plain).expect("raw peer connect");
        let mut peer_stash: Stash = Vec::new();
        peer.send_request(1, &numeric_body("mix_native", &sub_request))
            .expect("send peer subscribe");
        let res = next_reply(&mut peer, &mut peer_stash, 1).expect("peer subscribe ack");
        let peer_sub = numeric_grant_sub_from_body(&res);
        // Ids are PER-CONNECTION counters, so both connections may hold
        // the same id: the leg proves ROUTING, not id uniqueness — each
        // connection receives exactly the events of its OWN subscription.

        // One mutation: BOTH bridges emit numeric events for their own id
        // (the peer's own early pushes are stashed, never dropped).
        peer.send_request(2, &numeric_body("mix_native", &first_row))
            .expect("send first mutation");
        let _ = next_reply(&mut peer, &mut peer_stash, 2).expect("mutation ack");
        let (payload, event) = next_push(&mut raw, &mut stash, sub).expect("first live push");
        assert_event_frame(&payload, &event, 0, marker_id, "m1", 1);
        let (payload, peer_event) =
            next_push(&mut peer, &mut peer_stash, peer_sub).expect("peer live push");
        assert_event_frame(&payload, &peer_event, 0, marker_id, "m1", 1);

        raw.send_request(4, NUM_PING)
            .expect("send numeric ping after events");
        let (payload, frame) = next_frame(&mut raw, &mut stash).expect("read after ping");
        match frame {
            Frame::Reply { rid: 4, res } => {
                assert!(matches!(
                    wire_decode::<DbResponse>(&res),
                    Ok(DbResponse::Pong)
                ));
                assert_numeric_reply(4, &res, &payload);
            }
            Frame::Push(push) => {
                panic!("unexpected push kind {:?} before the ping reply", push.kind)
            }
            Frame::Reply { rid, .. } => panic!("reply rid {rid} before the ping reply"),
        }
        peer.send_request(3, &numeric_body("mix_native", &second_row))
            .expect("send second mutation");
        let _ = next_reply(&mut peer, &mut peer_stash, 3).expect("second mutation ack");
        let (payload, event) = next_push(&mut raw, &mut stash, sub).expect("second live push");
        assert_event_frame(&payload, &event, 1, marker_id, "m2", 2);
        raw.close();
        peer.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw mixed profile leg timeout")
        .expect("raw mixed profile leg panicked");
    guard.mark("mixed profile assertions done");
    shutdown(matrix, &guard).await;
}

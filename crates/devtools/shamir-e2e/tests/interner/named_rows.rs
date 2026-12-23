//! The SDK's path by name against a real server: one call writes and reads by
//! name; rows, cursors, point reads and pushes come back keyed by names.

use std::str::FromStr;
use std::time::Duration;

use futures::StreamExt;
use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::select;
use shamir_client::builder::val::{event, ReactiveEventField};
use shamir_client::builder::write::{doc, insert};
use shamir_client::builder::Query;
use shamir_client::{Client, NamedPush, NamedPushData, NamedSubscription, QueryValue};
use shamir_connect::common::push_envelope::PushKind;
use shamir_query_types::batch::SubBatchOp;
use shamir_query_types::hmac::{canonical_batch_op, compute_tag_hex, derive_session_hmac_key};
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::OpSlot;
use shamir_query_types::TableRef;
use shamir_types::mpack;
use shamir_types::types::record_id::RecordId;

use crate::cache_ops::with_client;

/// Insert two items by names nobody registered before, in one transaction.
async fn seed(client: &Client) {
    let reply = client
        .execute_named("ic", |batch, names| {
            let mut rows = Vec::new();
            for (sku, qty) in [("a", 2), ("b", 3)] {
                let row = doc()
                    .set("sku", sku)?
                    .set("qty", qty)?
                    .set("city", "Riga")?;
                rows.push(row.set_literal("meta", mpack!({ "origin": { "port": "Liepaja" } })));
            }
            batch.transactional();
            Ok(batch.try_insert("add", insert("items").rows(rows), &names.repo("main"))?)
        })
        .await
        .expect("write by name");
    assert!(reply.response.is_committed(), "transaction must commit");
}

fn text<'a>(row: &'a QueryValue, field: &str) -> Option<&'a str> {
    row.get(field).and_then(QueryValue::as_str)
}

/// Server aggregates may answer with an integer or a float.
fn number(row: &QueryValue, field: &str) -> Option<f64> {
    match row.get(field) {
        Some(QueryValue::Int(v)) => Some(*v as f64),
        Some(QueryValue::F64(v)) => Some(*v),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rows_come_back_keyed_by_names_in_every_shape() {
    with_client(|client: Client| async move {
        seed(&client).await;

        let reply = client
            .execute_named("ic", |batch, names| {
                let main = names.repo("main");
                let items = || Query::from("items").with_scope(main.clone());
                let full = batch.try_query("full", items().where_eq("sku", "a"))?;
                let columns = batch.try_query(
                    "columns",
                    items()
                        .select([select::named("code", "sku"), select::unnamed("qty")])
                        .order_by_asc("qty"),
                )?;
                let port = select::field(main.as_ref(), ["meta", "origin", "port"])?;
                let deep = batch.try_query("deep", items().select([port]))?;
                let total = select::sum(main.as_ref(), "qty", 0)?;
                let totals = batch.try_query(
                    "totals",
                    items()
                        .select([
                            select::named("town", "city"),
                            select::named("total", total),
                            select::unnamed(select::count_all(0)),
                        ])
                        .group_by("city"),
                )?;
                let mut inner = Batch::new();
                inner.try_query("one", items().where_eq("sku", "b"))?;
                let sub = batch.sub_batch_no_bind("sub", inner.try_build()?);
                let mut body = Batch::new();
                body.try_query("each", items().where_eq("sku", "a"))?;
                let each = batch.for_each("loop", vec![1_i64, 2], 0, body.try_build()?);
                Ok((full, columns, deep, totals, sub, each))
            })
            .await
            .expect("read by name");

        let (full, columns, deep, totals, sub, each) = &reply.handles;
        let response = &reply.response;

        let rows: Vec<QueryValue> = response.rows_as(full).expect("full rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(text(&rows[0], "sku"), Some("a"));
        assert!(rows[0].get("_id").is_some(), "{:?}", rows[0]);
        let port = rows[0]
            .get("meta")
            .and_then(|meta| meta.get("origin"))
            .and_then(|origin| text(origin, "port"));
        assert_eq!(port, Some("Liepaja"), "nested objects are named");

        let rows: Vec<QueryValue> = response.rows_as(columns).expect("columns");
        let codes: Vec<_> = rows.iter().map(|row| text(row, "code")).collect();
        assert_eq!(codes, [Some("a"), Some("b")]);
        assert_eq!(number(&rows[0], "qty"), Some(2.0));

        let rows: Vec<QueryValue> = response.rows_as(deep).expect("deep projection");
        assert_eq!(text(&rows[0], "port"), Some("Liepaja"));

        let rows: Vec<QueryValue> = response.rows_as(totals).expect("grouped");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(text(&rows[0], "town"), Some("Riga"));
        assert_eq!(number(&rows[0], "total"), Some(5.0));
        assert_eq!(number(&rows[0], "count"), Some(2.0));

        let value = response.results[&OpSlot(sub.slot())].value.clone();
        let Ok(QueryResultValue::SubBatch(children)) = value
            .expect("sub-batch value")
            .resolve(QueryResultValueKind::SubBatch)
        else {
            panic!("expected a sub-batch value");
        };
        assert_eq!(
            children[&OpSlot(0)].records[0].get_value_str("sku"),
            Some("b")
        );

        let value = response.results[&OpSlot(each.slot())].value.clone();
        let Ok(QueryResultValue::Loop(iterations)) = value
            .expect("loop value")
            .resolve(QueryResultValueKind::Loop)
        else {
            panic!("expected a loop value");
        };
        assert_eq!(iterations.len(), 2);
        for children in &iterations {
            assert_eq!(
                children[&OpSlot(0)].records[0].get_value_str("sku"),
                Some("a")
            );
        }
        client
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cursors_and_point_reads_are_named() {
    with_client(|client: Client| async move {
        seed(&client).await;

        let mut stream = client
            .open_cursor_named("ic", 1, |names| {
                Ok(Query::from("items")
                    .with_scope(names.repo("main"))
                    .select([select::named("code", "sku")])
                    .order_by_asc("qty"))
            })
            .await
            .expect("open cursor by name");
        let mut codes = Vec::new();
        while let Some(row) = stream.next().await {
            let row = row.expect("page");
            codes.push(row.get_value_str("code").map(str::to_owned));
        }
        assert_eq!(codes, [Some("a".to_owned()), Some("b".to_owned())]);
        drop(stream);

        let reply = client
            .execute_named("ic", |batch, names| {
                let query = Query::from("items")
                    .with_scope(names.repo("main"))
                    .where_eq("sku", "b");
                Ok(batch.try_query("one", query)?)
            })
            .await
            .expect("read by name");
        let rows: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("row");
        let key = RecordId::from_str(text(&rows[0], "_id").expect("record id")).expect("parses");

        let record = client
            .get_record_named("ic", "main", "items", key)
            .await
            .expect("point read by name");
        assert_eq!(record.get_value_str("sku"), Some("b"));
        client
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_field_nobody_wrote_matches_nothing() {
    with_client(|client: Client| async move {
        seed(&client).await;

        let reply = client
            .execute_named("ic", |batch, names| {
                let query = Query::from("items")
                    .with_scope(names.repo("main"))
                    .where_eq("never_written", 1);
                Ok(batch.try_query("none", query)?)
            })
            .await
            .expect("read an unwritten field");

        let rows: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
        assert!(rows.is_empty(), "{rows:?}");
        client
    })
    .await;
}

/// The next push that carries a change.
async fn next_change(subscription: &mut NamedSubscription<'_>) -> NamedPush {
    loop {
        let push = tokio::time::timeout(Duration::from_secs(30), subscription.next())
            .await
            .expect("push in time")
            .expect("subscription alive")
            .expect("named push");
        if push.data.is_some() {
            return push;
        }
    }
}

fn changed_sku(push: &NamedPush) -> Option<&str> {
    let Some(NamedPushData::Change(change)) = &push.data else {
        return None;
    };
    change.value.as_ref().and_then(|row| text(row, "sku"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn subscription_pushes_are_named() {
    with_client(|client: Client| async move {
        seed(&client).await;

        let reply = client
            .execute_named("ic", |batch, _| {
                let subscribe = Subscribe::table(TableRef::with_repo("main", "items"));
                Ok(batch.subscribe("sub", subscribe.with_initial().build()))
            })
            .await
            .expect("subscribe");
        let mut subscription = client
            .named_subscription(&reply, &reply.handles)
            .expect("granted");

        let mut snapshot = Vec::new();
        for _ in 0..2 {
            let push = next_change(&mut subscription).await;
            snapshot.push(changed_sku(&push).map(str::to_owned));
        }
        snapshot.sort();
        assert_eq!(snapshot, [Some("a".to_owned()), Some("b".to_owned())]);
        // The snapshot ends with `ready`; live delivery starts there.
        let ready = tokio::time::timeout(Duration::from_secs(30), subscription.next())
            .await
            .expect("ready in time")
            .expect("subscription alive")
            .expect("named push");
        assert_eq!(ready.envelope.push, PushKind::Ready);

        client
            .execute_named("ic", |batch, names| {
                let row = doc().set("sku", "c")?.set("qty", 1)?;
                Ok(batch.try_insert("add", insert("items").row(row), &names.repo("main"))?)
            })
            .await
            .expect("live write");
        let push = next_change(&mut subscription).await;
        assert_eq!(changed_sku(&push), Some("c"));
        drop(subscription);
        client
    })
    .await;
}

/// A delivered batch filters by the event that caused it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delivered_batch_reads_its_event() {
    with_client(|client: Client| async move {
        seed(&client).await;
        client
            .execute_named("ic", |batch, names| {
                let row = doc().set("sku", "put")?;
                Ok(batch.try_insert("add", insert("items").row(row), &names.repo("main"))?)
            })
            .await
            .expect("row named after an op");

        let reply = client
            .execute_named("ic", |batch, names| {
                let main = names.repo("main");
                let mut inner = Batch::new();
                inner.try_query(
                    "matched",
                    Query::from("items")
                        .with_scope(main)
                        .where_eq("sku", event(ReactiveEventField::Op)),
                )?;
                let mut body = inner.try_build()?;
                body.scopes.clear();
                let deliver = SubBatchOp {
                    batch: body,
                    bind: Default::default(),
                };
                let subscribe =
                    Subscribe::table(TableRef::with_repo("main", "items")).deliver_batch(deliver);
                Ok(batch.subscribe("sub", subscribe.build()))
            })
            .await
            .expect("subscribe");
        let mut subscription = client
            .named_subscription(&reply, &reply.handles)
            .expect("granted");

        client
            .execute_named("ic", |batch, names| {
                let row = doc().set("sku", "c")?;
                Ok(batch.try_insert("add", insert("items").row(row), &names.repo("main"))?)
            })
            .await
            .expect("live write");
        let push = next_change(&mut subscription).await;
        let Some(NamedPushData::Reactive(response)) = &push.data else {
            panic!("expected the delivered batch, got {:?}", push.data);
        };
        let records = &response.results[&OpSlot(0)].records;
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0].get_value_str("sku"), Some("put"));
        drop(subscription);
        client
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recreated_repository_works_by_name() {
    with_client(|client: Client| async move {
        seed(&client).await;

        let key = derive_session_hmac_key(&client.session_id());
        let drop_repo = |tag: String| {
            ddl::drop_repo("main")
                .cascade()
                .hmac(tag)
                .build()
                .expect("tag attached")
        };
        let canonical = canonical_batch_op("ic", &drop_repo(String::new())).expect("canonical");
        let mut drop_batch = Batch::new();
        drop_batch.op("drop", drop_repo(compute_tag_hex(&key, &canonical)));
        client
            .execute("ic", drop_batch.build())
            .await
            .expect("drop repo");
        let mut create = Batch::new();
        create.create_repo("repo", ddl::create_repo("main"));
        create.create_table("table", ddl::create_table("items").repo("main"));
        client
            .execute("ic", create.build())
            .await
            .expect("recreate repo");

        // The new dictionary is empty: cached ids would be refused.
        seed(&client).await;
        let reply = client
            .execute_named("ic", |batch, names| {
                let query = Query::from("items").with_scope(names.repo("main"));
                Ok(batch.try_query("all", query)?)
            })
            .await
            .expect("read after re-creation");
        let rows: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| text(row, "city") == Some("Riga")));
        client
    })
    .await;
}

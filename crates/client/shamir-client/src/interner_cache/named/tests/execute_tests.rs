//! The one-call path: registration before lowering, reads that may not
//! register, retries after a stale dictionary.

use std::sync::atomic::{AtomicUsize, Ordering};

use shamir_query_builder::batch::{Batch, Handle, SourceBuilder, Subscribe};
use shamir_query_builder::ddl;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::filter;
use shamir_query_builder::query::Query;
use shamir_query_builder::response::BatchResponseExt;
use shamir_query_builder::select;
use shamir_query_builder::write::{doc, insert, Insert};
use shamir_query_types::batch::{BatchOp, SubBatchOp};
use shamir_query_types::read::{FieldId, Pagination, QueryRecord};
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_types::mpack;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use super::server::{connect, refusal, rows, Fake, INC, INC2};
use crate::error::ClientError;
use crate::interner_cache::{NameScopes, NamedBuildError};

fn write_and_read(batch: &mut Batch, names: &NameScopes) -> Result<Handle, NamedBuildError> {
    let main = names.repo("main");
    let ann = doc().set("name", "Ann")?;
    batch.try_insert("add", insert("users").row(ann), &main)?;
    let query = Query::from("users")
        .with_scope(main)
        .where_eq("name", "Ann");
    Ok(batch.try_query("read", query)?)
}

fn read_name(batch: &mut Batch, names: &NameScopes) -> Result<Handle, NamedBuildError> {
    let query = Query::from("users")
        .with_scope(names.repo("main"))
        .where_eq("name", "Ann");
    Ok(batch.try_query("read", query)?)
}

#[tokio::test]
async fn new_names_are_registered_before_the_write_and_rows_come_back_named() {
    let fake = Fake::new(&[]).on_batch(|fake, _| rows(vec![(1, vec![fake.row("name", "Ann")])]));
    let (client, fake) = connect(fake);

    let reply = client
        .execute_named("db", write_and_read)
        .await
        .expect("one call");

    let found: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
    assert_eq!(found, vec![mpack!({ "name": "Ann" })]);
    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.log, ["dump", "touch", "batch"]);
    let scopes = &fake.batches[0].scopes;
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0].incarnation, INC.to_vec());
}

#[tokio::test]
async fn a_read_that_may_not_register_matches_nothing() {
    let mut fake = Fake::new(&["name"]);
    fake.read_only = true;
    let (client, fake) = connect(fake);

    client
        .execute_named("db", |batch, names| {
            let query = Query::from("users")
                .with_scope(names.repo("main"))
                .where_eq("never_written", 1);
            Ok(batch.try_query("read", query)?)
        })
        .await
        .expect("a read needs no write permission");

    let fake = fake.lock().expect("fake state");
    // The second dump is the refresh before giving a name up as absent.
    assert_eq!(fake.log, ["dump", "dump", "touch", "batch"]);
    let mut nothing = LocalFieldDictionary::new();
    nothing
        .touch("never_written", FieldId::new(u64::MAX).expect("nonzero"))
        .expect("fixture dictionary");
    let expected = filter::eq(&nothing, "never_written", 1).expect("lowers");
    let BatchOp::Read(query) = &fake.batches[0].queries.values().next().expect("read").op else {
        panic!("expected a read");
    };
    assert_eq!(query.r#where, Some(expected));
}

fn read_later(batch: &mut Batch, names: &NameScopes) -> Result<Handle, NamedBuildError> {
    let query = Query::from("users")
        .with_scope(names.repo("main"))
        .where_eq("later", 1);
    Ok(batch.try_query("read", query)?)
}

#[tokio::test]
async fn a_refused_name_is_not_asked_for_again_until_the_dictionary_moves() {
    let mut fake = Fake::new(&["name"]);
    fake.read_only = true;
    let (client, fake) = connect(fake);
    client.execute_named("db", read_later).await.expect("first");
    fake.lock().expect("fake state").log.clear();

    client
        .execute_named("db", read_later)
        .await
        .expect("second");
    // Only the delta refresh, which is what shows a new name.
    assert_eq!(fake.lock().expect("fake state").log, ["dump", "batch"]);

    {
        let mut fake = fake.lock().expect("fake state");
        // Another writer registers it.
        fake.names.push("later".to_owned());
        fake.log.clear();
    }
    client.execute_named("db", read_later).await.expect("third");

    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.log, ["dump", "batch"]);
    let BatchOp::Read(query) = &fake.batches[2].queries.values().next().expect("read").op else {
        panic!("expected a read");
    };
    let mut found = LocalFieldDictionary::new();
    found
        .touch("later", FieldId::new(fake.id_of("later")).expect("nonzero"))
        .expect("fixture dictionary");
    assert_eq!(
        query.r#where,
        Some(filter::eq(&found, "later", 1).expect("lowers"))
    );
}

#[tokio::test]
async fn a_batch_of_known_names_is_built_once() {
    let (client, _fake) = connect(Fake::new(&["name"]));
    client.dump_repo("db", "main").await.expect("dump");
    let builds = AtomicUsize::new(0);

    client
        .execute_named("db", |batch, names| {
            builds.fetch_add(1, Ordering::Relaxed);
            read_name(batch, names)
        })
        .await
        .expect("read");

    assert_eq!(builds.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn dictionary_mismatch_discards_the_cache_and_sends_once_more() {
    let mut stale_fault = WireFault::code(WireFaultCode::DictionaryMismatch);
    stale_fault.repo = Some(0);
    let stale_fault = std::sync::Arc::new(stale_fault);
    let fake = Fake::new(&["name"]).on_batch(move |fake, _| {
        if fake.batches.len() == 1 {
            fake.incarnation = INC2;
            fake.names = vec!["age".to_owned(), "name".to_owned()];
            return DbResponse::Error {
                fault: Box::new((*stale_fault).clone()),
            };
        }
        rows(vec![(0, vec![fake.row("name", "Ann")])])
    });
    let (client, fake) = connect(fake);

    let reply = client
        .execute_named("db", read_name)
        .await
        .expect("retried");

    let found: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
    assert_eq!(found, vec![mpack!({ "name": "Ann" })]);
    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.log, ["dump", "batch", "dump", "batch"]);
    assert_eq!(fake.batches[1].scopes[0].incarnation, INC2.to_vec());
    assert_ne!(fake.batches[0].queries, fake.batches[1].queries);
}

#[tokio::test]
async fn failed_refresh_after_refusal_keeps_its_source_and_does_not_resend() {
    let fake = Fake::new(&["name"])
        .refuse_dump_after_batch()
        .on_batch(|_, _| refusal(WireFaultCode::DictionaryMismatch));
    let (client, fake) = connect(fake);

    let error = client
        .execute_named("db", read_name)
        .await
        .expect_err("refresh refusal");

    assert!(matches!(&error, ClientError::RefreshFailed(source)
        if matches!(source.as_ref(), ClientError::Db { code, .. } if code == "access_denied")));
    assert!(error
        .to_string()
        .starts_with("dictionary refresh failed after refusal:"));
    assert!(!error.is_outcome_unknown());
    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.batches.len(), 1);
    assert_eq!(fake.log, ["dump", "batch", "dump"]);
}

#[tokio::test]
async fn a_second_dictionary_mismatch_is_returned() {
    let mut stale_fault = WireFault::code(WireFaultCode::DictionaryMismatch);
    stale_fault.repo = Some(0);
    let stale_fault = std::sync::Arc::new(stale_fault);
    let fake = Fake::new(&["name"]).on_batch(move |_, _| DbResponse::Error {
        fault: Box::new((*stale_fault).clone()),
    });
    let (client, fake) = connect(fake);

    let error = client
        .execute_named("db", read_name)
        .await
        .expect_err("one retry only");

    assert!(
        matches!(&error, ClientError::Db { code, .. } if code == "dictionary_mismatch"),
        "{error}"
    );
    assert_eq!(fake.lock().expect("fake state").batches.len(), 2);
}

#[tokio::test]
async fn a_recreated_repository_found_while_registering_starts_over() {
    let (client, fake) = connect(Fake::new(&[]));
    client
        .execute_named("db", write_and_read)
        .await
        .expect("first write");
    {
        let mut fake = fake.lock().expect("fake state");
        fake.incarnation = INC2;
        fake.names = Vec::new();
        fake.log.clear();
    }

    client
        .execute_named("db", |batch, names| {
            let row = doc().set("name", "Bob")?.set("extra", 1)?;
            Ok(batch.try_insert("add", insert("users").row(row), &names.repo("main"))?)
        })
        .await
        .expect("second write");

    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.log, ["touch", "dump", "touch", "batch"]);
    let sent = fake.batches.last().expect("sent");
    assert_eq!(sent.scopes[0].incarnation, INC2.to_vec());
}

#[tokio::test]
async fn dropping_a_repository_discards_its_dictionary() {
    let (client, _fake) = connect(Fake::new(&["name"]));
    client.dump_repo("db", "main").await.expect("dump");
    assert!(client.repo_dictionary("db", "main").is_some());
    let mut batch = Batch::new();
    batch.op(
        "drop",
        ddl::drop_repo("main")
            .hmac("00")
            .build()
            .expect("tag attached"),
    );

    client.execute("db", batch.build()).await.expect("drop");

    assert!(client.repo_dictionary("db", "main").is_none());
    assert!(client.resolve_field("db", "main", "name").is_none());
}

#[tokio::test]
async fn names_of_a_repository_created_by_the_same_batch_are_refused() {
    let (client, fake) = connect(Fake::new(&[]));

    let error = client
        .execute_named("db", |batch, names| {
            batch.create_repo("repo", ddl::create_repo("fresh"));
            let row = doc().set("name", "Ann")?;
            let add = Insert::with_repo("fresh", "users").row(row);
            Ok(batch.try_insert("add", add, &names.repo("fresh"))?)
        })
        .await
        .expect_err("cannot lower for a repository that does not exist yet");

    assert!(
        matches!(&error, ClientError::NotSent(m) if m.contains("created by this batch")),
        "{error}"
    );
    assert!(fake.lock().expect("fake state").log.is_empty());
}

// Red before: the row was lowered with the dictionary of the dropped
// repository; the server did everything and refused with `repository_replaced`.
#[tokio::test]
async fn names_of_a_repository_that_takes_over_a_name_are_refused() {
    let (client, fake) = connect(Fake::new(&["name"]));
    client.dump_repo("db", "main").await.expect("dump");
    fake.lock().expect("fake state").log.clear();

    let error = client
        .execute_named("db", |batch, names| {
            batch.try_op("drop", ddl::drop_repo("main").hmac("00"))?;
            batch.rename_repo("rename", ddl::rename_repo("next", "main"));
            let row = doc().set("name", "Ann")?;
            Ok(batch.try_insert("add", insert("users").row(row), &names.repo("main"))?)
        })
        .await
        .expect_err("the cached dictionary is that of the dropped repository");

    assert!(
        matches!(&error, ClientError::NotSent(m) if m.contains("renamed to this name")),
        "{error}"
    );
    assert!(fake.lock().expect("fake state").log.is_empty());
}

// Red before: each was a `Protocol` error, which says "may have been applied".
// A batch that cannot be built is `NotSent`; a failed step before the request
// keeps its own error under `BeforeSending`.
#[tokio::test]
async fn what_the_client_refuses_before_sending_leaves_nothing_unknown() {
    fn unbuildable(_: &mut Batch, _: &NameScopes) -> Result<Handle, NamedBuildError> {
        Err(NamedBuildError::Other("no such field".to_owned()))
    }
    fn one_label_twice(batch: &mut Batch, names: &NameScopes) -> Result<Handle, NamedBuildError> {
        let query = Query::from("users")
            .with_scope(names.repo("main"))
            .select([select::unnamed("name"), select::named("name", "city")]);
        Ok(batch.try_query("read", query)?)
    }
    let (client, fake) = connect(Fake::new(&["name", "city"]));
    // Its reply to the dump binds one name to two ids.
    let (broken, broken_fake) = connect(Fake::new(&["other", "other"]));

    let errors = [
        client
            .execute_named("db", unbuildable)
            .await
            .expect_err("build"),
        client
            .execute_named("db", one_label_twice)
            .await
            .expect_err("labels"),
        broken
            .execute_named("db", write_and_read)
            .await
            .expect_err("dump"),
        broken
            .get_record_named("db", "main", "users", RecordId::new())
            .await
            .expect_err("dump"),
    ];

    assert!(
        matches!(errors[0], ClientError::NotSent(_)),
        "{:?}",
        errors[0]
    );
    // The labels are a fault of the request, the dump one of its reply.
    for error in &errors[1..] {
        assert!(
            matches!(error, ClientError::BeforeSending(source)
                if matches!(source.as_ref(), ClientError::Protocol(_) | ClientError::Decode(_))),
            "{error:?}"
        );
    }
    for error in errors {
        assert!(!error.is_outcome_unknown(), "{error}");
        assert!(!error.is_retryable(), "{error}");
    }
    assert!(!fake.lock().expect("fake state").log.contains(&"batch"));
    assert_eq!(
        broken_fake.lock().expect("fake state").log,
        ["dump", "dump"]
    );
}

// A new-server outer fence is retried once only when its typed marker is present;
// an unmarked dictionary mismatch from an older server remains unknown.
#[tokio::test]
async fn an_inner_dictionary_mismatch_is_returned_without_retry() {
    let fake = Fake::new(&["name"]).on_batch(|_, _| refusal(WireFaultCode::DictionaryMismatch));
    let (client, fake) = connect(fake);

    let error = client
        .execute_named("db", |batch, _| {
            Ok(batch.call("run", "f", Vec::<i64>::new()))
        })
        .await
        .expect_err("refused by the function's inner request");
    assert!(error.is_outcome_unknown(), "{error}");
    assert!(!error.is_retryable(), "{error}");
    assert_eq!(fake.lock().expect("fake state").batches.len(), 1);
}

#[tokio::test]
async fn an_outer_dictionary_fence_with_a_call_retries_once() {
    let fake = Fake::new(&["name"]).on_batch(|fake, _| {
        if fake.batches.len() == 1 {
            fake.incarnation = INC2;
            fake.names = vec!["age".to_owned(), "name".to_owned()];
            let mut fault = WireFault::code(WireFaultCode::DictionaryMismatch);
            fault.repo = Some(0);
            return DbResponse::Error {
                fault: Box::new(fault),
            };
        }
        rows(vec![(1, vec![fake.row("name", "Ann")])])
    });
    let (client, fake) = connect(fake);

    let result = client
        .execute_named("db", |batch, names| {
            batch.call("run", "f", Vec::<i64>::new());
            read_name(batch, names)
        })
        .await;

    assert!(result.is_ok(), "outer fence should retry: {result:?}");
    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.batches.len(), 2);
    assert_eq!(fake.batches[1].scopes[0].incarnation, INC2.to_vec());
}

#[tokio::test]
async fn a_write_without_field_names_declares_the_dictionary() {
    let (client, fake) = connect(Fake::new(&["name"]));

    client
        .execute_named("db", |batch, names| {
            Ok(batch.try_insert("add", insert("users").row(doc()), &names.repo("main"))?)
        })
        .await
        .expect("an empty record");

    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.log, ["dump", "batch"]);
    assert_eq!(fake.batches[0].scopes[0].incarnation, INC.to_vec());
}

#[tokio::test]
async fn a_cursor_with_a_stale_fence_reopens_with_the_live_one() {
    let (client, fake) = connect(Fake::new(&["name"]));
    client.dump_repo("db", "main").await.expect("dump");
    fake.lock().expect("fake state").incarnation = INC2;

    let mut stream = client
        .open_cursor_named("db", 10, |names| {
            Ok(Query::from("users").with_scope(names.repo("main")))
        })
        .await
        .expect("reopened");

    let row = futures::StreamExt::next(&mut stream)
        .await
        .expect("one row")
        .expect("named");
    assert_eq!(row.get_value_str("name"), Some("Ann"));
    assert_eq!(
        fake.lock().expect("fake state").log,
        ["dump", "cursor", "dump", "cursor"]
    );
}

/// Red before (#2839): the request left with the page, and the server dropped it.
#[tokio::test]
async fn a_cursor_over_a_query_with_a_page_of_its_own_is_refused_before_it_is_sent() {
    let (client, fake) = connect(Fake::new(&["name"]));

    let opened = client
        .open_cursor_named("db", 10, |names| {
            let users = Query::from("users").with_scope(names.repo("main"));
            Ok(users.limit(5))
        })
        .await;

    let Err(ClientError::NotSent(text)) = opened else {
        panic!("a page of the query must be refused");
    };
    assert!(text.contains(Pagination::REFUSED_ON_A_CURSOR), "{text}");
    assert!(fake.lock().expect("fake state").log.is_empty());
}

fn watch_filtered(batch: &mut Batch, names: &NameScopes) -> Result<Handle, NamedBuildError> {
    let status = filter::eq(names.repo("main").as_ref(), "status", "paid")?;
    let source = SourceBuilder::table("users").filter(status).build();
    Ok(batch.subscribe("watch", Subscribe::source(source).build()))
}

#[tokio::test]
async fn named_subscription_without_an_active_grant_is_a_reply_result() {
    let fake = Fake::new(&["name"]).on_batch(|_, _| rows(Vec::new()));
    let (client, fake) = connect(fake);

    let reply = client
        .execute_named("db", |batch, _| {
            Ok(batch.subscribe("watch", Subscribe::table("users").build()))
        })
        .await
        .expect("the server replied with a batch");
    let Err(error) = client.named_subscription(&reply, &reply.handles) else {
        panic!("the server did not activate this subscription");
    };

    assert!(matches!(
        error,
        ClientError::NamedSubscriptionUnavailable { slot: 0 }
    ));
    assert!(!error.is_outcome_unknown());
    assert_eq!(fake.lock().expect("fake state").batches.len(), 1);
}

fn watch_delivered(batch: &mut Batch, names: &NameScopes) -> Result<Handle, NamedBuildError> {
    let mut body = Batch::new();
    let query = Query::from("users")
        .with_scope(names.repo("main"))
        .where_eq("status", "paid");
    body.try_query("read", query)?;
    let sub = SubBatchOp {
        batch: body.try_into_request()?,
        bind: shamir_collections::new_map(),
    };
    let watch = Subscribe::table("users").deliver_batch(sub);
    Ok(batch.subscribe("watch", watch.build()))
}

#[tokio::test]
async fn a_subscription_on_a_never_written_field_is_refused_before_it_is_sent() {
    let mut fake = Fake::new(&["name"]);
    fake.read_only = true;
    let (client, fake) = connect(fake);

    let errors = [
        client
            .execute_named("db", watch_filtered)
            .await
            .expect_err("filter"),
        client
            .execute_named("db", watch_delivered)
            .await
            .expect_err("delivery"),
    ];

    for error in errors {
        assert!(
            matches!(&error, ClientError::Db { code, message, .. }
                if code == "unknown_field" && message.contains("\"status\"")),
            "{error}"
        );
    }
    assert!(!fake.lock().expect("fake state").log.contains(&"batch"));
}

#[tokio::test]
async fn admin_replies_come_back_with_their_member_names() {
    let fake = Fake::new(&[]).on_batch(|_, _| {
        let text = |value: &str| DVal::String(value.to_owned());
        let values = vec![text("t"), text("main"), DVal::Bool(true), DVal::Bool(false)];
        rows(vec![(
            0,
            vec![QueryRecord::Result(DVal::Array(values), None)],
        )])
    });
    let (client, _fake) = connect(fake);

    let reply = client
        .execute_named("db", |batch, _| {
            Ok(batch.create_table("create", ddl::create_table("t")))
        })
        .await
        .expect("admin batch");

    let found: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
    assert_eq!(
        found,
        vec![mpack!({
            "created_table": "t",
            "repo": "main",
            "created": true,
            "existed": false,
        })]
    );
}

#[test]
fn probing_reuses_the_repo_key_for_a_repeated_field_call() {
    let names = NameScopes::probing(Box::new(|_| None));
    let scope = names.repo("main");
    let first = scope.field("missing").expect("placeholder id");
    let second = scope.field("missing").expect("placeholder id");
    assert_eq!(first, second);
    assert_eq!(Some(first), FieldId::new(1 << 62));
    assert!(names.resolved().is_none());
    assert_eq!(names.repo_key_copies(), 1);
}

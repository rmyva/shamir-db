//! A stored record (a replication or `changes_since` value) is named by the
//! dictionary it was written under, not by whatever is cached.

use shamir_collections::new_map;
use shamir_query_types::read::{QueryRecord, TypedReplyDto};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::value::InnerValue;

use super::server::{connect, rows, Fake, INC, INC2};
use crate::error::ClientError;
use crate::ChangesSinceResponse;

/// The stored bytes of a record whose field 1 is "Ann".
fn record() -> Vec<u8> {
    let mut fields = new_map();
    fields.insert(InternerKey::new(1), InnerValue::Str("Ann".to_owned()));
    InnerValue::Map(fields)
        .to_bytes()
        .expect("encode record")
        .to_vec()
}

#[tokio::test]
async fn a_record_of_a_replaced_repository_is_not_named_by_the_cached_dictionary() {
    let (client, fake) = connect(Fake::new(&["secret"]));
    client.dump_repo("db", "main").await.expect("dump");
    {
        let mut fake = fake.lock().expect("fake state");
        fake.incarnation = INC2;
        fake.names = vec!["name".to_owned()];
    }

    let named = client
        .name_record("db", "main", Some(INC2), &record())
        .await
        .expect("named by its own dictionary");

    assert_eq!(
        named.get("name").and_then(|value| value.as_str()),
        Some("Ann")
    );
    assert!(named.get("secret").is_none(), "{named:?}");
    assert_eq!(fake.lock().expect("fake state").log, ["dump", "dump"]);
}

#[tokio::test]
async fn a_record_of_the_replaced_dictionary_is_refused() {
    let (client, fake) = connect(Fake::new(&["name"]));
    fake.lock().expect("fake state").incarnation = INC2;

    let error = client
        .name_record("db", "main", Some(INC), &record())
        .await
        .expect_err("the live dictionary is another one");

    let ClientError::Protocol(message) = error else {
        panic!("unexpected error: {error:?}");
    };
    assert!(message.contains("was replaced"), "{message}");
}

#[tokio::test]
async fn a_record_without_a_dictionary_is_named_by_the_cached_one() {
    let (client, _fake) = connect(Fake::new(&["name"]));
    client.dump_repo("db", "main").await.expect("dump");

    let named = client
        .name_record("db", "main", None, &record())
        .await
        .expect("named by the cache");

    assert_eq!(
        named.get("name").and_then(|value| value.as_str()),
        Some("Ann")
    );
}

#[tokio::test]
async fn changes_since_reports_the_dictionary_it_declared() {
    let (client, _fake) = connect(Fake::new(&["name"]).on_batch(|_, _| {
        let reply = ChangesSinceResponse {
            changes_since: 0,
            events: Vec::new(),
            gap_at: None,
            visible_through: None,
            lineage_id: None,
            history_epoch: None,
        };
        let reply = TypedReplyDto::ChangesSinceResponse(reply);
        rows(vec![(0, vec![QueryRecord::TypedReply(Box::new(reply))])])
    }));
    client.dump_repo("db", "main").await.expect("dump");

    let (_, dictionary) = client
        .changes_since_with_dictionary("db", "main", 0, None)
        .await
        .expect("changes_since");

    assert_eq!(dictionary, Some(INC));
}

//! What a call over a lost connection says: a read and a call that was never
//! sent leave nothing unknown; only a sent write does.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::{ddl, query::Query};
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::wire::DbRequest;
use tokio::io::DuplexStream;

use crate::client::LifecycleHooks;
use crate::tests::schema_migration::harness::{bound, read_request};
use crate::{Client, ClientError};

fn connect() -> (Client, DuplexStream, DuplexStream) {
    let (client_writer, requests) = tokio::io::duplex(64 * 1024);
    let (replies, client_reader) = tokio::io::duplex(64 * 1024);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    (client, requests, replies)
}

fn read() -> BatchRequest {
    let mut batch = Batch::new();
    batch.query("r", Query::from("items").unwrap_build());
    batch.try_build().expect("batch")
}

fn write() -> BatchRequest {
    let mut batch = Batch::new();
    batch.create_db("d", ddl::create_db("shop"));
    batch.try_build().expect("batch")
}

/// The failure of `batch` when the connection drops after it was sent.
async fn lost_in_flight(batch: BatchRequest) -> (Client, ClientError) {
    let (client, mut requests, replies) = connect();
    let peer = async {
        let (_, request) = bound(read_request(&mut requests))
            .await
            .expect("the request");
        assert!(matches!(request, DbRequest::Execute { .. }), "{request:?}");
        drop(replies);
    };
    let (result, ()) = bound(async { tokio::join!(client.execute("db", batch), peer) }).await;
    let error = result.expect_err("no reply");
    (client, error)
}

#[tokio::test]
async fn only_a_sent_write_has_an_unknown_outcome() {
    let (_client, error) = lost_in_flight(read()).await;
    assert!(
        matches!(error, ClientError::ConnectionClosed(..)),
        "{error}"
    );
    assert!(!error.is_outcome_unknown(), "{error}");

    let (client, error) = lost_in_flight(write()).await;
    assert!(error.is_outcome_unknown(), "{error}");

    // Every later call names the lost connection and sends nothing.
    for _ in 0..3 {
        let later = bound(client.execute("db", write()))
            .await
            .expect_err("closed");
        assert!(
            matches!(later, ClientError::ConnectionClosed(..)),
            "{later}"
        );
        assert!(!later.is_outcome_unknown(), "{later}");
    }
}

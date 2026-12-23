//! Client query-version negotiation and interner-epoch advertisement
//! (RV-CLIENT-1C219006): the legacy default, the v1/v2 outbound-frame
//! tombstone of `interner_epochs` (checked by decoding the real frame
//! over `Client::for_test` duplex pipes, including against a warm cache).
//!
//! §B3 tombstoned the ambient interner epoch channel: no outbound Execute
//! frame advertises `interner_epochs`, whether the local cache is cold, an
//! explicit batch member was populated, or the per-repo cache is warm.

use shamir_query_builder::batch::Batch;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::DbRequest;
use tokio::io::AsyncReadExt;

use crate::client::TestRequestFrame;
use crate::Client;

const DB: &str = "ic";
const REPO: &str = "main";

#[tokio::test]
async fn rv_client_1c219006_default_client_version_is_legacy() {
    let (s2c, _unused) = tokio::io::duplex(1024);
    let (reader, _write) = tokio::io::split(s2c);
    let (_read, writer) = tokio::io::split(tokio::io::duplex(1024).0);
    let client = Client::for_test(reader, writer, crate::client::LifecycleHooks::default());
    assert_eq!(client.server_query_version_for_test(), 0, "legacy default");
    drop(client);
}

#[tokio::test]
async fn rv_client_1c219006_v1_execution_does_not_create_cache_keys() {
    // Check the encoded request, not only the admission predicate.
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (_server_to_client, client_reader) = tokio::io::duplex(64 * 1024);
    let mut batch = Batch::new();
    batch.query(
        "read",
        shamir_query_builder::Query::from("items").unwrap_build(),
    );
    let client = Client::for_test(
        client_reader,
        client_to_server,
        crate::client::LifecycleHooks::default(),
    );
    let execute = tokio::spawn(async move { client.execute("ic", batch.build()).await });
    let mut prefix = [0u8; 4];
    server_reader
        .read_exact(&mut prefix)
        .await
        .expect("frame prefix");
    let len = u32::from_be_bytes(prefix) as usize;
    assert!(len <= 64 * 1024, "bounded test frame");
    let mut frame = vec![0; len];
    server_reader
        .read_exact(&mut frame)
        .await
        .expect("frame body");
    let envelope = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
    let DbRequest::Execute { batch, .. } = wire_decode(&envelope.req).expect("execute request")
    else {
        panic!("expected Execute");
    };
    assert!(
        batch.interner_epochs.is_empty(),
        "legacy execution sends no cursor"
    );
    execute.abort();
    let _ = execute.await;
}

#[tokio::test]
async fn rv_client_1c219006_v2_execution_advertises_cold_epoch() {
    // §B3 tombstoned the ambient interner-epoch channel: the epoch map is
    // removed on the wire, so even a locally populated request must carry
    // NO epochs in the actual outbound frame (decode the real bytes).
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (_server_to_client, client_reader) = tokio::io::duplex(64 * 1024);
    let mut batch = Batch::new();
    batch.query(
        "read",
        shamir_query_builder::Query::from("items").unwrap_build(),
    );
    batch.query(
        "other",
        shamir_query_builder::Query::with_repo("explicit-other", "items").unwrap_build(),
    );
    let client = Client::for_test(
        client_reader,
        client_to_server,
        crate::client::LifecycleHooks::default(),
    );
    client.set_server_query_version_for_test(2);
    let mut batch = batch.build();
    batch.interner_epochs.insert("explicit-other".into(), 42);
    let execute = tokio::spawn(async move { client.execute("ic", batch).await });
    let mut prefix = [0u8; 4];
    server_reader
        .read_exact(&mut prefix)
        .await
        .expect("frame prefix");
    let len = u32::from_be_bytes(prefix) as usize;
    assert!(len <= 64 * 1024, "bounded frame from client-under-test");
    let mut frame = vec![0; len];
    server_reader
        .read_exact(&mut frame)
        .await
        .expect("frame body");
    let envelope = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
    let DbRequest::Execute { batch, .. } = wire_decode(&envelope.req).expect("execute request")
    else {
        panic!("expected Execute");
    };
    assert_eq!(
        batch.interner_epochs.len(),
        0,
        "the retired interner_epochs member must never reappear on the wire"
    );
    execute.abort();
    let _ = execute.await;
}

#[tokio::test]
async fn rv_client_1c219006_legacy_warm_cache_sends_no_epochs() {
    // §B3 tombstone against a WARM cache: even when the client already has
    // a cached epoch and entries for the repo, the legacy outbound Execute
    // frame must carry no `interner_epochs`.
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (_server_to_client, client_reader) = tokio::io::duplex(64 * 1024);
    let mut batch = Batch::new();
    batch.query(
        "read",
        shamir_query_builder::Query::from("items").unwrap_build(),
    );
    let client = Client::for_test(
        client_reader,
        client_to_server,
        crate::client::LifecycleHooks::default(),
    );
    let fm = client.interner_cache().get_or_create(DB, REPO);
    fm.insert_entry("sku", 7);
    fm.set_epoch(9);
    assert_eq!(fm.id_of("sku"), Some(7), "warm cache entry precondition");
    assert_eq!(fm.epoch(), 9, "warm cache epoch precondition");
    let execute = tokio::spawn(async move { client.execute(DB, batch.build()).await });
    let mut prefix = [0u8; 4];
    server_reader
        .read_exact(&mut prefix)
        .await
        .expect("frame prefix");
    let len = u32::from_be_bytes(prefix) as usize;
    assert!(len <= 64 * 1024, "bounded test frame");
    let mut frame = vec![0; len];
    server_reader
        .read_exact(&mut frame)
        .await
        .expect("frame body");
    let envelope = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
    let DbRequest::Execute { batch, .. } = wire_decode(&envelope.req).expect("execute request")
    else {
        panic!("expected Execute");
    };
    assert!(
        batch.interner_epochs.is_empty(),
        "legacy warm-cache execution must send no interner_epochs"
    );
    execute.abort();
    let _ = execute.await;
}

#[tokio::test]
async fn rv_client_1c219006_v2_warm_cache_sends_no_epochs() {
    // §B3 tombstone against a WARM cache on a v2 client: the retired
    // `interner_epochs` member must still never appear on the outbound frame.
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (_server_to_client, client_reader) = tokio::io::duplex(64 * 1024);
    let mut batch = Batch::new();
    batch.query(
        "read",
        shamir_query_builder::Query::from("items").unwrap_build(),
    );
    let client = Client::for_test(
        client_reader,
        client_to_server,
        crate::client::LifecycleHooks::default(),
    );
    client.set_server_query_version_for_test(2);
    let fm = client.interner_cache().get_or_create(DB, REPO);
    fm.insert_entry("sku", 7);
    fm.set_epoch(9);
    assert_eq!(fm.id_of("sku"), Some(7), "warm cache entry precondition");
    assert_eq!(fm.epoch(), 9, "warm cache epoch precondition");
    let execute = tokio::spawn(async move { client.execute(DB, batch.build()).await });
    let mut prefix = [0u8; 4];
    server_reader
        .read_exact(&mut prefix)
        .await
        .expect("frame prefix");
    let len = u32::from_be_bytes(prefix) as usize;
    assert!(len <= 64 * 1024, "bounded test frame");
    let mut frame = vec![0; len];
    server_reader
        .read_exact(&mut frame)
        .await
        .expect("frame body");
    let envelope = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
    let DbRequest::Execute { batch, .. } = wire_decode(&envelope.req).expect("execute request")
    else {
        panic!("expected Execute");
    };
    assert!(
        batch.interner_epochs.is_empty(),
        "v2 warm-cache execution must send no interner_epochs"
    );
    execute.abort();
    let _ = execute.await;
}

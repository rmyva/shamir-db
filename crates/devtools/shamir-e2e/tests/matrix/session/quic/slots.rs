//! Who holds a connection slot, and what a stopping server still delivers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use quinn::crypto::rustls::QuicClientConfig;
use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::write::{doc, Insert};
use shamir_client::builder::Query;
use shamir_client::{Client, QueryValue};
use shamir_transport_quic::limits::{ALPN, DRAIN_ON_DROP};
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use super::relay::Relay;
use crate::common::{boot, boot_with, create_db_and_items, options};

/// A complete frame that is no handshake message.
const GARBAGE: &[u8] = &[0x00, 0x00, 0x00, 0x03, 0xc1, 0xc1, 0xc1];

/// An attempt whose Retry is never answered (a spoofed source address never
/// sees it) holds no slot of the address it names.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attempt_without_the_retry_answer_takes_no_slot() {
    let matrix = boot_with(|config| {
        config.security.connection.max_active_connections_per_ip = 1;
        config.security.connection.auth_init_timeout_ms = 600_000;
    })
    .await;
    let mut relay = Relay::start(matrix.quic).await;
    relay.mute(true);
    let base = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())
        .expect("client config");
    let mut tls = (*base).clone();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = QuicClientConfig::try_from(tls).expect("quic client config");
    let mut endpoint =
        quinn::Endpoint::client("127.0.0.1:0".parse().expect("address")).expect("endpoint");
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));
    let _connecting = endpoint.connect(relay.addr, "localhost").expect("connect");
    // The server has answered, so it has decided about the slot.
    relay.lost(|lost| lost.datagrams > 0).await;

    let client = Client::connect(options(matrix.tcp))
        .await
        .expect("the only slot of the address is free");

    client.close().await;
    matrix.shutdown().await;
}

/// The slot is held until the peer has the bytes or the server gives up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connection_keeps_its_slot_while_it_delivers() {
    let matrix = boot_with(|config| {
        config.security.connection.max_active_connections_per_ip = 1;
    })
    .await;
    let relay = Relay::start(matrix.quic).await;
    let connection = shamir_transport_quic::connect(relay.addr, "localhost")
        .await
        .expect("connect");
    let mut stream = connection.open_stream().await.expect("stream");
    // The server ends the stream; its client never acknowledges that.
    relay.mute(true);
    let refused_at = Instant::now();
    stream.write_all(GARBAGE).await.expect("write");

    let admitted_after = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let attempt = refused_at.elapsed();
            if let Ok(client) = Client::connect(options(matrix.tcp)).await {
                client.close().await;
                return attempt;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the slot is released in the end");

    // A lower bound: a slow machine cannot make it fail.
    assert!(
        admitted_after >= DRAIN_ON_DROP,
        "the slot was free after {admitted_after:?}"
    );
    matrix.shutdown().await;
}

/// A reply of many packets, written and not yet delivered when the stop
/// arrives, is delivered before the connection closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopping_server_delivers_the_reply_it_has_written() {
    const DB: &str = "quic_stop";
    const ROWS: usize = 4;
    let matrix = boot().await;
    let admin = Client::connect(options(matrix.tcp)).await.expect("connect");
    create_db_and_items(&admin, DB).await;
    admin
        .execute_named(DB, |batch, names| {
            for n in 0..ROWS {
                let row = doc().set("blob", "x".repeat(64 * 1024))?;
                batch.try_insert(
                    format!("w{n}"),
                    Insert::with_repo("main", "items").row(row),
                    &names.repo("main"),
                )?;
            }
            Ok(())
        })
        .await
        .expect("insert");
    admin.close().await;

    let mut relay = Relay::start(matrix.quic).await;
    let client = Client::connect_quic(options(relay.addr))
        .await
        .expect("connect_quic");
    let read = || {
        client.execute_named(DB, |batch, names| {
            let all = Query::from("items").with_scope(names.repo("main"));
            Ok(batch.try_query("all", all)?)
        })
    };
    // Once before the relay is muted: the client learns the field names.
    read().await.expect("first read");
    relay.mute(true);

    let tcp = matrix.tcp;
    let stop = async {
        // Several full datagrams: the reply (an MTU probe goes alone).
        relay.lost(|lost| lost.full >= 4).await;
        tokio::join!(matrix.shutdown(), async {
            // The listeners are gone, so the stop has reached the connections.
            tokio::time::timeout(Duration::from_secs(30), async {
                while TcpStream::connect(tcp).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the listener closes");
            relay.mute(false);
        });
    };
    let pending = tokio::time::timeout(Duration::from_secs(30), read());
    let (reply, ()) = tokio::join!(pending, stop);

    let reply = reply.expect("an end").expect("the written reply arrives");
    let rows: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
    assert_eq!(rows.len(), ROWS);
}

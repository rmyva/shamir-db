//! A raw QUIC peer of the server: streams it is not granted, early data and
//! hostile bytes.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use quinn::crypto::rustls::QuicClientConfig;
use rustls::client::{ClientSessionStore, Tls12ClientSessionValue, Tls13ClientSessionValue};
use rustls::pki_types::ServerName;
use rustls::NamedGroup;
use shamir_client::Client;
use shamir_transport_quic::limits::ALPN;
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::common::{boot, boot_with, options};

/// A frame header that declares 16 MiB before the login.
const OVERSIZED: &[u8] = &[0x01, 0x00, 0x00, 0x00];
/// A complete frame that is no handshake message.
const GARBAGE: &[u8] = &[0x00, 0x00, 0x00, 0x03, 0xc1, 0xc1, 0xc1];

/// Counts the session tickets the server sends.
#[derive(Debug, Default)]
struct TicketCounter(AtomicUsize);

impl ClientSessionStore for TicketCounter {
    fn set_kx_hint(&self, _: ServerName<'static>, _: NamedGroup) {}

    fn kx_hint(&self, _: &ServerName<'_>) -> Option<NamedGroup> {
        None
    }

    fn set_tls12_session(&self, _: ServerName<'static>, _: Tls12ClientSessionValue) {}

    fn tls12_session(&self, _: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        None
    }

    fn remove_tls12_session(&self, _: &ServerName<'static>) {}

    fn insert_tls13_ticket(&self, _: ServerName<'static>, _: Tls13ClientSessionValue) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    fn take_tls13_ticket(&self, _: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        None
    }
}

/// The server ends the stream, whatever it says first.
async fn assert_ended<R: AsyncRead + Unpin>(stream: &mut R) {
    let mut reply = Vec::new();
    // An error is an end too.
    let _ = tokio::time::timeout(
        Duration::from_secs(20),
        AsyncReadExt::read_to_end(stream, &mut reply),
    )
    .await
    .expect("the server closes the connection");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_stream_is_not_granted() {
    let matrix = boot().await;
    let connection = shamir_transport_quic::connect(matrix.quic, "localhost")
        .await
        .expect("connect");
    let _first = connection.open_stream().await.expect("the one stream");

    assert!(connection.open_stream().now_or_never().is_none());

    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hostile_bytes_close_the_connection_and_leave_the_server_serving() {
    // Far beyond the wait below: the server must refuse, not time out.
    let matrix = boot_with(|config| {
        config.security.connection.auth_init_timeout_ms = 600_000;
    })
    .await;
    for bytes in [OVERSIZED, GARBAGE] {
        let connection = shamir_transport_quic::connect(matrix.quic, "localhost")
            .await
            .expect("connect");
        let mut stream = connection.open_stream().await.expect("stream");
        stream.write_all(bytes).await.expect("write");
        assert_ended(&mut stream).await;
    }

    let client = Client::connect_quic(options(matrix.quic))
        .await
        .expect("connect_quic");
    client.ping().await.expect("ping");
    client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_accepts_no_early_data() {
    let matrix = boot().await;
    let base = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())
        .expect("client config");
    let mut tls = (*base).clone();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.enable_early_data = true;
    let tickets = Arc::new(TicketCounter::default());
    tls.resumption = rustls::client::Resumption::store(tickets.clone());
    let crypto = QuicClientConfig::try_from(tls).expect("quic client config");
    let mut endpoint =
        quinn::Endpoint::client("127.0.0.1:0".parse().expect("address")).expect("endpoint");
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));

    for attempt in 0..2 {
        let connecting = endpoint.connect(matrix.quic, "localhost").expect("connect");
        let connecting = match connecting.into_0rtt() {
            Ok(_) => panic!("0-RTT was offered on attempt {attempt}"),
            Err(connecting) => connecting,
        };
        let connection = connecting.await.expect("handshake");
        // The server answers only after the handshake, so a ticket would be
        // here by the time it closes.
        let (mut send, mut recv) = connection.open_bi().await.expect("stream");
        send.write_all(GARBAGE).await.expect("write");
        assert_ended(&mut recv).await;
    }
    assert_eq!(
        tickets.0.load(Ordering::Relaxed),
        0,
        "a session ticket was issued"
    );

    matrix.shutdown().await;
}

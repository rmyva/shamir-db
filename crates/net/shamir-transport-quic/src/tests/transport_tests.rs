use std::sync::Arc;

use futures_util::FutureExt;
use quinn::crypto::rustls::QuicClientConfig;
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::support::{listener, pair, streams};
use crate::limits;

#[tokio::test]
async fn both_ends_export_the_same_channel_binding() {
    let (listener, addr) = listener();
    let (client, server) = pair(&listener, addr).await;
    let binding = client.exporter().expect("client exporter");
    assert_eq!(binding, server.exporter().expect("server exporter"));
    assert_ne!(binding, [0u8; 32]);
}

#[tokio::test]
async fn neither_side_is_granted_more_than_the_one_stream() {
    let (listener, addr) = listener();
    let (client, server) = pair(&listener, addr).await;
    let _streams = streams(&client, &server).await;

    assert!(client.inner.open_bi().now_or_never().is_none());
    assert!(client.inner.open_uni().now_or_never().is_none());
    assert!(client.inner.max_datagram_size().is_none());
    assert!(server.inner.open_bi().now_or_never().is_none());
    assert!(server.inner.open_uni().now_or_never().is_none());
    assert!(server.inner.max_datagram_size().is_none());
}

/// A client that offers early data gets no ticket to offer it with.
#[tokio::test]
async fn early_data_is_refused() {
    let (listener, addr) = listener();
    let base = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())
        .expect("client config");
    let mut tls = (*base).clone();
    tls.alpn_protocols = vec![limits::ALPN.to_vec()];
    tls.enable_early_data = true;
    let crypto = QuicClientConfig::try_from(tls).expect("quic client config");
    let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).expect("endpoint");
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));

    for attempt in 0..2 {
        let connecting = endpoint.connect(addr, "localhost").expect("connect");
        let connecting = match connecting.into_0rtt() {
            Ok(_) => panic!("0-RTT was offered on attempt {attempt}"),
            Err(connecting) => connecting,
        };
        let accept = async {
            let incoming = listener.accept().await.expect("incoming");
            incoming.handshake().await.expect("server handshake")
        };
        let (client, server) = tokio::join!(connecting, accept);
        let client = crate::QuicConnection {
            inner: client.expect("client handshake"),
        };
        // A round trip: a ticket would have arrived before the reply.
        let (mut client_stream, mut server_stream) = streams(&client, &server).await;
        server_stream.write_all(b"ok").await.expect("reply");
        let mut reply = [0u8; 2];
        client_stream.read_exact(&mut reply).await.expect("read");
    }
}

/// Write, then close: nothing is lost, also past the flow-control window.
#[tokio::test]
async fn shutdown_and_drop_deliver_every_byte() {
    for orderly in [true, false] {
        let (listener, addr) = listener();
        let (client, server) = pair(&listener, addr).await;
        let (mut client_stream, mut server_stream) = streams(&client, &server).await;
        // A drop drains under a time bound, a shutdown does not.
        let size = if orderly {
            limits::RECEIVE_WINDOW as usize * 3
        } else {
            256 * 1024
        };
        let sent: Vec<u8> = (0..size).map(|i| i as u8).collect();

        let writer = async {
            server_stream.write_all(&sent).await.expect("write");
            if orderly {
                server_stream.shutdown().await.expect("shutdown");
            }
            drop(server_stream);
            drop(server);
        };
        let reader = async {
            let mut received = Vec::new();
            client_stream
                .read_to_end(&mut received)
                .await
                .expect("read to the end");
            received
        };
        let ((), received) = tokio::join!(writer, reader);
        assert_eq!(received.len(), size, "orderly={orderly}");
        assert!(received == sent, "orderly={orderly}");
    }
}

#[tokio::test]
async fn a_server_shutdown_close_reads_as_end_of_stream() {
    let (listener, addr) = listener();
    let (client, server) = pair(&listener, addr).await;
    let (mut client_stream, _server_stream) = streams(&client, &server).await;

    server.close_for_shutdown();

    let mut byte = [0u8; 1];
    assert_eq!(client_stream.read(&mut byte).await.expect("orderly end"), 0);
}

#[tokio::test]
async fn a_loaded_listener_validates_the_address_and_still_connects() {
    let (mut listener, addr) = listener();
    listener.retry_threshold = 0;
    let (client, server) = pair(&listener, addr).await;
    let _streams = streams(&client, &server).await;
}

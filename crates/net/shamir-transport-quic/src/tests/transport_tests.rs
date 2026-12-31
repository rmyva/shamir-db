use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ConnectionError, VarInt};
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

use super::support::{listener, pair, streams, TicketCounter};
use crate::{connect, limits};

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
    let tickets = Arc::new(TicketCounter::default());
    tls.resumption = rustls::client::Resumption::store(tickets.clone());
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
    assert_eq!(tickets.issued(), 0, "a session ticket was issued");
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

/// The client has finished the handshake and the server has it, too, but has not
/// taken the connection yet when it stops. Code 0 would tell the client that he
/// was refused.
#[tokio::test]
async fn a_stop_during_the_handshake_is_told_as_a_stop() {
    let patience = Duration::from_secs(60);
    let (listener, addr) = listener();
    let (stop, stopping) = oneshot::channel::<()>();
    let client = tokio::spawn(connect(addr, "localhost"));
    let incoming = listener.accept().await.expect("incoming");
    let mut handshake = Box::pin(incoming.handshake_unless(async {
        let _ = stopping.await;
    }));
    assert!((&mut handshake).now_or_never().is_none(), "nothing to stop");
    let client = client.await.expect("the client").expect("client handshake");
    // Sent once the server has the last message of the handshake.
    tokio::time::timeout(patience, async {
        while client.inner.stats().frame_rx.handshake_done == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the end of the handshake at the server");

    stop.send(()).expect("the server waits for it");
    let taken = handshake.await.expect("no error of the handshake");
    assert!(taken.is_none(), "a connection of a server that stops");

    let closed = tokio::time::timeout(patience, client.inner.closed()).await;
    match closed.expect("the close of the server") {
        ConnectionError::ApplicationClosed(close) => {
            assert_eq!(close.error_code, VarInt::from_u32(limits::CLOSE_SHUTDOWN));
        }
        other => panic!("not closed by the server: {other}"),
    }
}

#[tokio::test]
async fn only_an_attempt_with_a_validated_address_is_accepted() {
    let (listener, addr) = listener();
    let accept = async {
        let incoming = listener.accept().await.expect("incoming");
        assert!(incoming.address_validated(), "the Retry was skipped");
        incoming.handshake().await.expect("server handshake")
    };
    let (client, server) = tokio::join!(connect(addr, "localhost"), accept);
    let _streams = streams(&client.expect("client handshake"), &server).await;
}

/// The owner of a server's connection waits for the peer, not a detached task.
#[tokio::test]
async fn finishing_waits_until_the_peer_has_the_bytes() {
    let (listener, addr) = listener();
    let (resume, resumed) = std::sync::mpsc::channel::<()>();
    let (done, finished) = oneshot::channel::<()>();
    let (stopped, frozen) = oneshot::channel::<()>();
    // The client has a runtime of its own: while that is not driven, it
    // acknowledges nothing.
    let client = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("client runtime");
        let (client, mut stream) = runtime.block_on(async {
            let client = connect(addr, "localhost").await.expect("connect");
            let mut stream = client.open_stream().await.expect("open");
            stream.write_all(b"x").await.expect("write");
            stream.read_exact(&mut [0u8; 1]).await.expect("go");
            (client, stream)
        });
        stopped.send(()).expect("server alive");
        resumed.recv().expect("resume");
        let reply = runtime.block_on(async {
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).await.expect("read");
            // Keeps acknowledging until the server is done.
            let _ = finished.await;
            reply
        });
        drop(client);
        reply
    });
    let incoming = listener.accept().await.expect("incoming");
    let server = incoming.handshake().await.expect("server handshake");
    let mut server_stream = server.accept_stream().await.expect("accept");
    server_stream.read_exact(&mut [0u8; 1]).await.expect("read");
    let delivery = server_stream.delivery();
    server_stream.write_all(b"g").await.expect("go");
    frozen.await.expect("client stopped");
    server_stream.write_all(b"reply").await.expect("write");
    drop(server_stream);

    let mut finishing = Box::pin(server.finish(Some(delivery), false, false));
    assert!(
        (&mut finishing).now_or_never().is_none(),
        "finished while the peer had acknowledged nothing"
    );

    resume.send(()).expect("client alive");
    finishing.await;
    done.send(()).expect("client alive");
    assert_eq!(client.await.expect("client"), b"reply");
}

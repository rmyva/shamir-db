use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quinn::crypto::rustls::QuicClientConfig;
use quinn::{RecvStream, SendStream};
use rustls::client::{ClientSessionStore, Tls12ClientSessionValue, Tls13ClientSessionValue};
use rustls::pki_types::ServerName;
use rustls::NamedGroup;
use shamir_transport_tcp::tls::{
    generate_self_signed_server_cert, make_client_config_app_authenticated,
    make_server_config_from_pem, AppLayerServerAuth,
};

use crate::limits;
use crate::{connect, QuicConnection, QuicListener, QuicStream};

pub(super) fn tls() -> Arc<rustls::ServerConfig> {
    let (cert, key) =
        generate_self_signed_server_cert(vec!["localhost".into()]).expect("self-signed cert");
    make_server_config_from_pem(&cert, &key).expect("server config")
}

pub(super) fn listener() -> (QuicListener, SocketAddr) {
    let listener = QuicListener::bind("127.0.0.1:0".parse().unwrap(), &tls()).expect("bind");
    let addr = listener.local_addr().expect("local addr");
    (listener, addr)
}

/// Both ends of one connection.
pub(super) async fn pair(
    listener: &QuicListener,
    addr: SocketAddr,
) -> (QuicConnection, QuicConnection) {
    let accept = async {
        let incoming = listener.accept().await.expect("incoming");
        incoming.handshake().await.expect("server handshake")
    };
    let (client, server) = tokio::join!(connect(addr, "localhost"), accept);
    (client.expect("client handshake"), server)
}

/// Both ends of the stream; the client writes `hello` so the server sees it.
pub(super) async fn streams(
    client: &QuicConnection,
    server: &QuicConnection,
) -> (QuicStream, QuicStream) {
    let mut client_stream = client.open_stream().await.expect("open");
    shamir_transport_tcp::write_frame(&mut client_stream, b"hello")
        .await
        .expect("write");
    let mut server_stream = server.accept_stream().await.expect("accept");
    let hello = shamir_transport_tcp::read_frame(&mut server_stream, 64)
        .await
        .expect("read");
    assert_eq!(hello, b"hello");
    (client_stream, server_stream)
}

/// The HTTP/3 streams that must stay open for the session to live: the
/// server's control stream and the client's CONNECT answer stream.
pub(super) struct H3Streams {
    _control: SendStream,
    _response: RecvStream,
}

/// Both ends of a WebTransport session on the browser listener, as a real
/// browser drives it: ALPN `h3`, SETTINGS, the extended CONNECT with an
/// `Origin`, then the session's one bidirectional stream. Returned too: the
/// CONNECT request stream (ending it ends the session), the HTTP/3 streams
/// that must stay open, and the server's connection, for
/// [`QuicConnection::lift_receive_window`].
pub(super) async fn webtransport_pair(
    listener: &QuicListener,
    addr: SocketAddr,
) -> (
    QuicStream,
    QuicStream,
    SendStream,
    H3Streams,
    QuicConnection,
) {
    let base = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())
        .expect("client config");
    let mut tls = (*base).clone();
    tls.alpn_protocols = vec![limits::H3_ALPN.to_vec()];
    let crypto = QuicClientConfig::try_from(tls).expect("quic client config");
    let mut endpoint =
        quinn::Endpoint::client("127.0.0.1:0".parse().expect("address")).expect("endpoint");
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));
    // The client handshake and the server accept run together: neither can
    // finish alone.
    let connection = endpoint.connect(addr, "localhost").expect("connect");
    let incoming = async {
        let incoming = listener.accept().await.expect("incoming");
        incoming.handshake().await.expect("server handshake")
    };
    let (connection, server) = tokio::join!(connection, incoming);
    let connection = connection.expect("client handshake");
    let server_connection = server.clone();

    let accept = async {
        let request = server.accept_webtransport().await.expect("session request");
        request.accept().await.expect("session stream")
    };
    let session = async {
        let mut control = connection.open_uni().await.expect("control stream");
        let mut settings = web_transport_proto::Settings::default();
        settings.enable_webtransport(1);
        settings.write(&mut control).await.expect("settings");
        let (mut connect_send, mut connect_recv) =
            connection.open_bi().await.expect("connect stream");
        let url = format!("https://localhost:{}/shamir/v1/browser", addr.port())
            .parse::<url::Url>()
            .expect("url");
        let origin = web_transport_proto::http::HeaderValue::from_static("https://browser.example");
        let connect = web_transport_proto::ConnectRequest::new(url)
            .with_header(web_transport_proto::http::header::ORIGIN, origin);
        connect.write(&mut connect_send).await.expect("CONNECT");
        let status = web_transport_proto::ConnectResponse::read(&mut connect_recv)
            .await
            .expect("response");
        assert_eq!(status.status, web_transport_proto::http::StatusCode::OK);
        let (mut send, recv) = connection.open_bi().await.expect("session stream");
        let mut head = Vec::new();
        web_transport_proto::Frame::WEBTRANSPORT.encode(&mut head);
        web_transport_proto::VarInt::try_from(u64::from(connect_send.id()))
            .expect("session id")
            .encode(&mut head);
        send.write_all(&head).await.expect("stream header");
        let held = H3Streams {
            _control: control,
            _response: connect_recv,
        };
        (QuicStream::new(send, recv), connect_send, held)
    };
    let (server_stream, (client_stream, connect, held)) = tokio::join!(accept, session);
    (
        client_stream,
        server_stream,
        connect,
        held,
        server_connection,
    )
}

/// Counts the session tickets the server sends.
#[derive(Debug, Default)]
pub(super) struct TicketCounter(AtomicUsize);

impl TicketCounter {
    pub(super) fn issued(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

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

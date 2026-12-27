//! A WebTransport client over `quinn`, as a browser drives the session.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ConnectionError, RecvStream, SendStream};
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_scram_test_support::{v2_scram_exchange_bound, Binding, HeldSession};
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};
use web_transport_proto::http::{header, HeaderValue, StatusCode};
use web_transport_proto::{ConnectRequest, ConnectResponse, Frame, Settings, VarInt};

use crate::common::{BROWSER_ORIGIN, PASSWORD, USERNAME};

pub const PATH: &str = "/shamir/v1/browser";
pub const AWAIT: Duration = Duration::from_secs(20);

pub type Stream = tokio::io::Join<RecvStream, SendStream>;

/// A connection with its HTTP/3 control and CONNECT streams, kept open.
pub struct Session {
    pub connection: quinn::Connection,
    _control: SendStream,
    pub request: SendStream,
    _response: RecvStream,
    pub status: StatusCode,
}

/// A QUIC connection with ALPN `h3`.
pub async fn quic(addr: SocketAddr) -> quinn::Connection {
    quic_with_alpn(addr, b"h3").await
}

/// A QUIC connection with ALPN `alpn` (`h3` for the browser profile,
/// `shamir_transport_quic::limits::ALPN` for the native one).
pub async fn quic_with_alpn(addr: SocketAddr, alpn: &[u8]) -> quinn::Connection {
    let base = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())
        .expect("client config");
    let mut tls = (*base).clone();
    tls.alpn_protocols = vec![alpn.to_vec()];
    let crypto = QuicClientConfig::try_from(tls).expect("quic client config");
    let mut endpoint =
        quinn::Endpoint::client("127.0.0.1:0".parse().expect("address")).expect("endpoint");
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));
    endpoint
        .connect(addr, "localhost")
        .expect("connect")
        .await
        .expect("handshake")
}

/// SETTINGS, then the CONNECT request for `path`, and the server's answer.
pub async fn connect(addr: SocketAddr, path: &str, origin: Option<&str>) -> Session {
    let connection = quic(addr).await;
    let mut control = connection.open_uni().await.expect("control stream");
    let mut settings = Settings::default();
    settings.enable_webtransport(1);
    settings.write(&mut control).await.expect("settings");
    let (mut request, mut response) = connection.open_bi().await.expect("request stream");
    let url = format!("https://localhost:{}{path}", addr.port())
        .parse::<url::Url>()
        .expect("url");
    let mut connect = ConnectRequest::new(url);
    if let Some(origin) = origin {
        let origin = HeaderValue::from_str(origin).expect("origin");
        connect = connect.with_header(header::ORIGIN, origin);
    }
    connect.write(&mut request).await.expect("CONNECT");
    let status = tokio::time::timeout(AWAIT, ConnectResponse::read(&mut response))
        .await
        .expect("an answer")
        .expect("response")
        .status;
    Session {
        connection,
        _control: control,
        request,
        _response: response,
        status,
    }
}

impl Session {
    /// The session's bidirectional stream, its HTTP/3 header written.
    pub async fn stream(&self) -> Stream {
        let (mut send, recv) = self.connection.open_bi().await.expect("stream");
        let mut head = Vec::new();
        Frame::WEBTRANSPORT.encode(&mut head);
        VarInt::try_from(u64::from(self.request.id()))
            .expect("session id")
            .encode(&mut head);
        send.write_all(&head).await.expect("stream header");
        tokio::io::join(recv, send)
    }
}

/// The application error code the server closed `connection` with.
pub async fn closed_with(connection: &quinn::Connection) -> u64 {
    let closed = tokio::time::timeout(AWAIT, connection.closed())
        .await
        .expect("the server closes the connection");
    let ConnectionError::ApplicationClosed(close) = closed else {
        panic!("closed by the server: {closed:?}");
    };
    close.error_code.into_inner()
}

/// An accepted session of the allowed origin, logged in on its stream.
pub async fn login(addr: SocketAddr) -> (Session, Stream, HeldSession) {
    let session = connect(addr, PATH, Some(BROWSER_ORIGIN)).await;
    assert_eq!(session.status, StatusCode::OK);
    let mut stream = session.stream().await;
    let binding = Binding {
        transport: TransportKind::Quic,
        mode: BindingMode::TlsNoExport,
        exporter: [0; 32],
    };
    let origin = Some(BROWSER_ORIGIN);
    let held = v2_scram_exchange_bound(&mut stream, USERNAME, PASSWORD, binding, origin).await;
    (session, stream, held)
}

use std::net::SocketAddr;
use std::sync::Arc;

use shamir_transport_tcp::tls::{generate_self_signed_server_cert, make_server_config_from_pem};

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

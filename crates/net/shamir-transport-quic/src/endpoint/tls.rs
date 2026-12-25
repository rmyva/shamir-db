//! quinn configurations over the workspace's rustls ones.

use std::sync::Arc;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{IdleTimeout, TransportConfig, VarInt};
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};

use crate::error::QuicError;
use crate::limits;

/// `peer_bidi` and `peer_uni` are how many streams of each kind the peer may
/// have open.
fn transport_config(
    peer_bidi: u32,
    peer_uni: u32,
    datagrams: Option<usize>,
    receive_window: u32,
) -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport
        .max_concurrent_bidi_streams(VarInt::from_u32(peer_bidi))
        .max_concurrent_uni_streams(VarInt::from_u32(peer_uni))
        .datagram_receive_buffer_size(datagrams)
        .stream_receive_window(VarInt::from_u32(limits::RECEIVE_WINDOW))
        .receive_window(VarInt::from_u32(receive_window))
        .send_window(limits::SEND_WINDOW)
        .max_idle_timeout(Some(IdleTimeout::from(VarInt::from_u32(
            limits::IDLE_TIMEOUT_MILLIS,
        ))))
        .keep_alive_interval(Some(limits::KEEP_ALIVE));
    transport
}

/// The native listener's configuration, over the certificate of `base`.
pub(crate) fn server_config(base: &rustls::ServerConfig) -> Result<quinn::ServerConfig, QuicError> {
    let transport = transport_config(1, 0, None, limits::PRE_LOGIN_RECEIVE_WINDOW);
    listener_config(base, limits::ALPN, transport)
}

/// The browser listener's configuration: HTTP/3 for one WebTransport session.
pub(crate) fn webtransport_server_config(
    base: &rustls::ServerConfig,
) -> Result<quinn::ServerConfig, QuicError> {
    let transport = transport_config(
        limits::WEBTRANSPORT_BIDI_STREAMS,
        limits::WEBTRANSPORT_UNI_STREAMS,
        Some(limits::WEBTRANSPORT_DATAGRAM_BUFFER),
        limits::PRE_LOGIN_RECEIVE_WINDOW,
    );
    listener_config(base, limits::H3_ALPN, transport)
}

fn listener_config(
    base: &rustls::ServerConfig,
    alpn: &[u8],
    transport: TransportConfig,
) -> Result<quinn::ServerConfig, QuicError> {
    let mut tls = base.clone();
    tls.alpn_protocols = vec![alpn.to_vec()];
    // Early data can be replayed; without tickets there is nothing to resume.
    tls.max_early_data_size = 0;
    tls.send_tls13_tickets = 0;
    let crypto = QuicServerConfig::try_from(tls).map_err(|_| QuicError::NoInitialCipherSuite)?;
    let mut server = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    server
        .transport_config(Arc::new(transport))
        .migration(false)
        .max_incoming(limits::MAX_INCOMING)
        .incoming_buffer_size(limits::INCOMING_BUFFER)
        .incoming_buffer_size_total(limits::INCOMING_BUFFER_TOTAL);
    Ok(server)
}

/// The client's configuration: the server is proven by the application layer
/// (exporter binding, Ed25519, pin), as on TCP.
pub(crate) fn client_config() -> Result<quinn::ClientConfig, QuicError> {
    let base = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())?;
    let mut tls = (*base).clone();
    tls.alpn_protocols = vec![limits::ALPN.to_vec()];
    tls.enable_early_data = false;
    tls.resumption = rustls::client::Resumption::disabled();
    let crypto = QuicClientConfig::try_from(tls).map_err(|_| QuicError::NoInitialCipherSuite)?;
    let mut client = quinn::ClientConfig::new(Arc::new(crypto));
    client.transport_config(Arc::new(transport_config(
        0,
        0,
        None,
        limits::RECEIVE_WINDOW,
    )));
    Ok(client)
}

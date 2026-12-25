//! quinn configurations over the workspace's rustls ones.

use std::sync::Arc;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{IdleTimeout, TransportConfig, VarInt};
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};

use crate::error::QuicError;
use crate::limits;

/// `peer_bidi` is how many bidirectional streams the peer may have open.
fn transport_config(peer_bidi: u32) -> Arc<TransportConfig> {
    let mut transport = TransportConfig::default();
    transport
        .max_concurrent_bidi_streams(VarInt::from_u32(peer_bidi))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .datagram_receive_buffer_size(None)
        .stream_receive_window(VarInt::from_u32(limits::RECEIVE_WINDOW))
        .receive_window(VarInt::from_u32(limits::RECEIVE_WINDOW))
        .send_window(limits::SEND_WINDOW)
        .max_idle_timeout(Some(IdleTimeout::from(VarInt::from_u32(
            limits::IDLE_TIMEOUT_MILLIS,
        ))))
        .keep_alive_interval(Some(limits::KEEP_ALIVE));
    Arc::new(transport)
}

/// The listener's configuration, over the certificate of `base`.
pub(crate) fn server_config(base: &rustls::ServerConfig) -> Result<quinn::ServerConfig, QuicError> {
    let mut tls = base.clone();
    tls.alpn_protocols = vec![limits::ALPN.to_vec()];
    // Early data can be replayed; without tickets there is nothing to resume.
    tls.max_early_data_size = 0;
    tls.send_tls13_tickets = 0;
    let crypto = QuicServerConfig::try_from(tls).map_err(|_| QuicError::NoInitialCipherSuite)?;
    let mut server = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    server
        .transport_config(transport_config(1))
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
    client.transport_config(transport_config(0));
    Ok(client)
}

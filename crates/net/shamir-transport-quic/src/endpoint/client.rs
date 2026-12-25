//! The client side.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use quinn::Endpoint;

use super::tls::client_config;
use crate::channel::QuicConnection;
use crate::error::QuicError;

/// Connect to a QUIC listener. The caller bounds it in time: a blocked UDP
/// path gives no answer at all.
pub async fn connect(addr: SocketAddr, server_name: &str) -> Result<QuicConnection, QuicError> {
    let local: SocketAddr = match addr {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    // The endpoint's driver lives as long as the connection does.
    let endpoint = Endpoint::client(local)?;
    let inner = endpoint
        .connect_with(client_config()?, addr, server_name)?
        .await?;
    Ok(QuicConnection { inner })
}

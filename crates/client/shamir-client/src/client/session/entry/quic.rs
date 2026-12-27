//! QUIC entry points: [`Client::connect_quic`] and
//! [`Client::connect_key_quic`]. The same three steps as the TCP twins: dial,
//! SCRAM or key login, assemble.

use std::sync::atomic::AtomicU8;
use std::sync::Arc;

use rustls::crypto::aws_lc_rs::default_provider;

use shamir_connect::common::username::NormalizedUsername;
use shamir_types::core::own_frame::on_heap;

use crate::client::session::client::Client;
use crate::client::session::entry::native::KeyLoginInputs;
use crate::client::session::entry::{bound_handshake, PHASE_QUIC};
use crate::client::session::options::{ConnectOptions, KeyConnectOptions};
use crate::client::transport::dial_quic;
use crate::error::ClientError;

impl Client {
    /// Run the full QUIC→SCRAM handshake against a `kind: quic` listener
    /// (`profile: tls_exporter`) and return a ready client. Same options and
    /// trust model as [`Client::connect`]. `connect_timeout` bounds the QUIC
    /// handshake; a blocked UDP path ends in
    /// [`ClientError::ConnectTimeout`], with no fallback to TCP.
    pub async fn connect_quic(opts: ConnectOptions) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let phase = Arc::new(AtomicU8::new(PHASE_QUIC));
        let handshake_timeout = opts.handshake_timeout;
        let fut = async {
            let dialed = on_heap(|| {
                dial_quic(
                    opts.addr,
                    &opts.server_name,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            on_heap(|| Self::scram_and_assemble(dialed, opts, username, phase.as_ref(), None)).await
        };
        bound_handshake(handshake_timeout, &phase, fut).await
    }

    /// Key login over QUIC: the transport of [`Client::connect_quic`], the
    /// credential of [`Client::connect_key`].
    pub async fn connect_key_quic(opts: KeyConnectOptions) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let phase = Arc::new(AtomicU8::new(PHASE_QUIC));
        let handshake_timeout = opts.handshake_timeout;
        let canonical_authority = opts.authority_to_sign();
        let fut = async {
            let dialed = on_heap(|| {
                dial_quic(
                    opts.addr,
                    &opts.server_name,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            on_heap(|| {
                Self::key_and_assemble(
                    dialed,
                    KeyLoginInputs {
                        username,
                        kid: opts.kid,
                        credential: opts.credential,
                        trusted_pin: opts.trusted_pin,
                        canonical_authority,
                        origin: opts.origin,
                        request_timeout: opts.request_timeout,
                    },
                    Some(phase.as_ref()),
                )
            })
            .await
        };
        bound_handshake(handshake_timeout, &phase, fut).await
    }
}

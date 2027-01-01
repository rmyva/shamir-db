//! [`QuicConnection`]: an established connection and its one stream.

use quinn::VarInt;
use shamir_transport_tcp::tls::{EXPORTER_CONTEXT, EXPORTER_LABEL};

use crate::channel::{Delivery, QuicStream};
use crate::error::QuicError;
use crate::limits;
use crate::webtransport::WebTransportRequest;

/// An established QUIC connection.
#[derive(Debug, Clone)]
pub struct QuicConnection {
    pub(crate) inner: quinn::Connection,
}

impl QuicConnection {
    /// The channel binding: same label, context and length as on TCP.
    pub fn exporter(&self) -> Result<[u8; 32], QuicError> {
        let mut out = [0u8; 32];
        self.inner
            .export_keying_material(&mut out, EXPORTER_LABEL, EXPORTER_CONTEXT)
            .map_err(|_| QuicError::Exporter)?;
        Ok(out)
    }

    /// Server side, once the peer has logged in: let it send
    /// [`limits::RECEIVE_WINDOW`] bytes ahead of the reader.
    pub fn lift_receive_window(&self) {
        self.inner
            .set_receive_window(VarInt::from_u32(limits::RECEIVE_WINDOW));
    }

    /// Client side: open the connection's stream. The server sees it with the
    /// first bytes written.
    pub async fn open_stream(&self) -> Result<QuicStream, QuicError> {
        let (send, recv) = self.inner.open_bi().await?;
        Ok(QuicStream::new(send, recv))
    }

    /// Server side: the stream the client opened.
    pub async fn accept_stream(&self) -> Result<QuicStream, QuicError> {
        let (send, recv) = self.inner.accept_bi().await?;
        Ok(QuicStream::new(send, recv))
    }

    /// Server side of a browser listener: send the HTTP/3 settings and read the
    /// client's session request. Anything but an extended CONNECT for
    /// WebTransport closes the connection. The caller bounds it in time.
    pub async fn accept_webtransport(&self) -> Result<WebTransportRequest, QuicError> {
        WebTransportRequest::read(self.inner.clone()).await
    }

    /// Server side, once nothing of the connection is served any more: wait
    /// until the peer has the stream's bytes and, on a `browser` listener,
    /// until the session is over; with `stopping`, then close with the shutdown
    /// code. `delivery` is that of the served stream, if there was one.
    pub async fn finish(&self, delivery: Option<Delivery>, browser: bool, stopping: bool) {
        let tail = match delivery {
            Some(Delivery(dropped)) => dropped.await.ok(),
            None => None,
        };
        let session = match tail {
            Some(mut tail) => {
                tail.acknowledged().await;
                tail.session.take()
            }
            None => None,
        };
        if session.is_some() {
            // A browser discards unread data of a closed session, acknowledged
            // or not: the client, having read to the end, closes first.
            let _ = tokio::time::timeout(limits::SESSION_LINGER, self.inner.closed()).await;
        }
        if stopping {
            self.close_for_shutdown();
            return;
        }
        drop(session);
        if browser {
            let _ = tokio::time::timeout(limits::SHUTDOWN_WAIT, self.inner.closed()).await;
        }
    }

    /// Close because the server is shutting down.
    pub fn close_for_shutdown(&self) {
        self.inner.close(
            VarInt::from_u32(limits::CLOSE_SHUTDOWN),
            b"server shutting down",
        );
    }

    /// Client side, for tests: whether the server has said that it has the whole
    /// handshake.
    #[cfg(any(test, feature = "test-util"))]
    pub fn handshake_confirmed(&self) -> bool {
        self.inner.stats().frame_rx.handshake_done > 0
    }

    /// For tests: the code with which the peer closes the connection; `None` when
    /// it ends in another way.
    #[cfg(any(test, feature = "test-util"))]
    pub async fn closed_with(&self) -> Option<u64> {
        match self.inner.closed().await {
            quinn::ConnectionError::ApplicationClosed(close) => Some(close.error_code.into_inner()),
            _ => None,
        }
    }
}

//! [`WebTransportRequest`]: the server side of one WebTransport session
//! (HTTP/3 extended CONNECT) over an established connection.

use quinn::{RecvStream, SendStream, VarInt};
use tokio::sync::oneshot;
use web_transport_proto::http::{header, StatusCode};
use web_transport_proto::{ConnectRequest, ConnectResponse, Frame, Settings, VarInt as H3VarInt};

use super::watch::watch;
use crate::channel::QuicStream;
use crate::error::QuicError;
use crate::limits;

/// Why a session is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The path is not the endpoint's: 404.
    NotFound,
    /// The origin is not allowed: 403.
    Forbidden,
}

/// A CONNECT request that waits for an answer. The caller bounds every step in
/// time.
pub struct WebTransportRequest {
    connection: quinn::Connection,
    /// The server's HTTP/3 control stream; closing it ends the connection.
    control: SendStream,
    send: SendStream,
    recv: RecvStream,
    request: ConnectRequest,
}

impl WebTransportRequest {
    pub(crate) async fn read(connection: quinn::Connection) -> Result<Self, QuicError> {
        let mut control = connection.open_uni().await?;
        let mut settings = Settings::default();
        settings.enable_webtransport(1);
        settings.write(&mut control).await?;
        let (send, mut recv) = connection.accept_bi().await?;
        let request = match ConnectRequest::read(&mut recv).await {
            Ok(request) => request,
            Err(error) => {
                close(&connection, limits::H3_MESSAGE_ERROR);
                return Err(error.into());
            }
        };
        Ok(Self {
            connection,
            control,
            send,
            recv,
            request,
        })
    }

    /// The requested path.
    pub fn path(&self) -> &str {
        self.request.url.path()
    }

    /// The `Origin` header, when there is exactly one and it is text.
    pub fn origin(&self) -> Option<&str> {
        let mut values = self.request.headers.get_all(header::ORIGIN).iter();
        match (values.next(), values.next()) {
            (Some(value), None) => value.to_str().ok(),
            _ => None,
        }
    }

    /// Answer with a status and close the connection.
    pub async fn reject(mut self, refusal: Refusal) -> Result<(), QuicError> {
        let status = match refusal {
            Refusal::NotFound => StatusCode::NOT_FOUND,
            Refusal::Forbidden => StatusCode::FORBIDDEN,
        };
        ConnectResponse::new(status).write(&mut self.send).await?;
        // Cannot fail: the answer is the stream's first and only finish.
        let _ = self.send.finish();
        // Closing at once would discard the answer.
        let _ = tokio::time::timeout(limits::SHUTDOWN_WAIT, self.send.stopped()).await;
        close(&self.connection, limits::H3_NO_ERROR);
        Ok(())
    }

    /// Accept the session and wait for its one bidirectional stream. The
    /// connection is closed when the stream is dropped, when the client ends the
    /// session and on anything the session does not grant.
    pub async fn accept(mut self) -> Result<QuicStream, QuicError> {
        ConnectResponse::new(StatusCode::OK)
            .write(&mut self.send)
            .await?;
        // A session is named after the stream of its CONNECT request.
        let session_id = u64::from(self.send.id());
        let (stream_alive, stream_gone) = oneshot::channel();
        tokio::spawn(watch(
            self.connection.clone(),
            self.control,
            self.send,
            self.recv,
            stream_gone,
        ));
        let (send, mut recv) = self.connection.accept_bi().await?;
        let signal = H3VarInt::read(&mut recv).await;
        let id = H3VarInt::read(&mut recv).await;
        let ours = matches!(signal, Ok(signal) if signal == Frame::WEBTRANSPORT.0)
            && matches!(id, Ok(id) if id.into_inner() == session_id);
        if !ours {
            close(&self.connection, limits::H3_GENERAL_PROTOCOL_ERROR);
            return Err(QuicError::NotTheSessionStream);
        }
        Ok(QuicStream::in_session(send, recv, stream_alive))
    }
}

pub(super) fn close(connection: &quinn::Connection, code: u32) {
    connection.close(VarInt::from_u32(code), b"");
}

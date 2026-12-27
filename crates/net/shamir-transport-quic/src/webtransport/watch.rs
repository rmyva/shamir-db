//! What a session does beside its one stream: the HTTP/3 streams are kept
//! open and drained, and whatever the session does not grant closes the
//! connection.

use quinn::{RecvStream, SendStream, VarInt};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use web_transport_proto::{Capsule, Frame, StreamUni, VarInt as H3VarInt};

use super::request::close;
use crate::limits;

/// Bytes taken at a time from a stream whose content is discarded.
const DISCARD_CHUNK: usize = 4 * 1024;

/// Runs until the connection is over. `stream_gone` resolves once the session's
/// stream has delivered its bytes and is dropped, or never appeared.
pub(super) async fn watch(
    connection: quinn::Connection,
    _control: SendStream,
    mut connect_send: SendStream,
    mut connect_recv: RecvStream,
    stream_gone: oneshot::Receiver<()>,
) {
    tokio::select! {
        _ = stream_gone => {
            end_session(&mut connect_send).await;
            close(&connection, limits::H3_NO_ERROR);
        }
        // The client ends the session by ending its request stream.
        () = discard(&mut connect_recv) => close(&connection, limits::H3_NO_ERROR),
        code = unidirectional(&connection) => close(&connection, code),
        datagram = connection.read_datagram() => {
            if datagram.is_ok() {
                close(&connection, limits::H3_GENERAL_PROTOCOL_ERROR);
            }
        }
    }
}

/// Tell the client that the session is over, then give it time to take that in.
async fn end_session(connect_send: &mut SendStream) {
    let mut capsule = Vec::new();
    Capsule::CloseWebTransportSession {
        code: 0,
        reason: String::new(),
    }
    .encode(&mut capsule);
    let mut frame = Vec::new();
    Frame::DATA.encode(&mut frame);
    H3VarInt::from_u32(capsule.len() as u32).encode(&mut frame);
    frame.extend_from_slice(&capsule);
    let sent = async {
        if connect_send.write_all(&frame).await.is_ok() && connect_send.finish().is_ok() {
            let _ = connect_send.stopped().await;
        }
    };
    let _ = tokio::time::timeout(limits::SHUTDOWN_WAIT, sent).await;
}

async fn discard(stream: &mut RecvStream) {
    while let Ok(Some(_)) = stream.read_chunk(DISCARD_CHUNK, true).await {}
}

/// Serve the client's unidirectional streams; the close code of the first
/// violation. The stream limit of the connection bounds the tasks.
async fn unidirectional(connection: &quinn::Connection) -> u32 {
    let mut streams = JoinSet::new();
    loop {
        tokio::select! {
            accepted = connection.accept_uni() => match accepted {
                Ok(stream) => {
                    streams.spawn(one_unidirectional(stream));
                }
                Err(_) => return limits::H3_NO_ERROR,
            },
            Some(ended) = streams.join_next() => {
                if let Ok(Some(code)) = ended {
                    return code;
                }
            }
        }
    }
}

async fn one_unidirectional(mut stream: RecvStream) -> Option<u32> {
    let kind = StreamUni(H3VarInt::read(&mut stream).await.ok()?);
    match kind {
        // HTTP/3 itself: settings and the unused QPACK tables.
        StreamUni::CONTROL | StreamUni::QPACK_ENCODER | StreamUni::QPACK_DECODER => {
            discard(&mut stream).await;
            Some(limits::H3_CLOSED_CRITICAL_STREAM)
        }
        // A second stream of the application.
        StreamUni::WEBTRANSPORT => Some(limits::H3_STREAM_CREATION_ERROR),
        // Reserved types that keep peers tolerant are refused alone.
        _ => {
            let _ = stream.stop(VarInt::from_u32(limits::H3_STREAM_CREATION_ERROR));
            None
        }
    }
}

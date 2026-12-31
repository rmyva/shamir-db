//! The room of a reply. It leaves in one frame of its connection, and a frame
//! that is too long ends the connection with every other request on it. So a
//! handler asks for the room before it gives a reply out.

use std::future::Future;

use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

/// Most bytes of a reply frame around its body: the head of the array, the
/// role, the request id and the head of the body.
const ENVELOPE_BYTES: usize = 12;

tokio::task_local! {
    static REPLY_ROOM: usize;
}

/// The room for the body of a reply in a frame of at most `max_frame` bytes.
pub(crate) const fn room_in_frame(max_frame: usize) -> usize {
    max_frame.saturating_sub(ENVELOPE_BYTES)
}

/// Run a request whose reply may have `room` bytes. A task it spawns does not
/// see the room, so it is read before.
pub async fn with_reply_room<F: Future>(room: usize, request: F) -> F::Output {
    REPLY_ROOM.scope(room, request).await
}

/// Longest reply body of the running request; `None` where no frame carries it
/// (HTTP, mcp-jack, a call without a connection).
pub fn reply_room() -> Option<usize> {
    REPLY_ROOM.try_with(|room| *room).ok()
}

/// The refusal that goes out instead of a reply of `len` bytes; `None` when the
/// reply has room. A request that holds a state (a transaction, a cursor, a
/// subscription) never comes here with a reply that is too long: its handler
/// asked for the room before it moved that state.
pub(crate) fn refusal_without_room(len: usize, room: usize) -> Option<Vec<u8>> {
    if len <= room {
        return None;
    }
    tracing::warn!(len, room, "a reply does not fit into one frame, refused");
    let refusal = DbResponse::Error {
        fault: Box::new(WireFault::code(WireFaultCode::ResultTooLarge)),
    };
    // A fault that is only a code always encodes.
    Some(encode_reply(&refusal).unwrap_or_default())
}

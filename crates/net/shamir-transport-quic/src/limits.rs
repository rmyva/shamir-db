//! Bounds of a QUIC connection.

use std::time::Duration;

/// ALPN of the native profile.
pub const ALPN: &[u8] = b"shamir/1";

/// Bytes a peer may send ahead of the reader, per stream and per connection:
/// what a slow reader can make the other side hold.
pub const RECEIVE_WINDOW: u32 = 2 * 1024 * 1024;

/// The connection's bound on a server until the login
/// ([`QuicConnection::lift_receive_window`](crate::QuicConnection::lift_receive_window)).
pub const PRE_LOGIN_RECEIVE_WINDOW: u32 = 64 * 1024;

/// The only QUIC version served: v1 (RFC 9000).
pub const QUIC_V1: u32 = 1;

/// Bytes sent and not yet acknowledged that are kept for retransmission.
pub const SEND_WINDOW: u64 = 4 * 1024 * 1024;

/// A connection with no packet from the peer for this long is dead.
pub const IDLE_TIMEOUT_MILLIS: u32 = 30_000;

/// How often a quiet connection is pinged.
pub const KEEP_ALIVE: Duration = Duration::from_secs(10);

/// Connection attempts held before the accept loop takes them.
pub const MAX_INCOMING: usize = 1024;

/// Bytes buffered for one attempt not yet accepted.
pub const INCOMING_BUFFER: u64 = 64 * 1024;

/// Bytes buffered for all attempts not yet accepted.
pub const INCOMING_BUFFER_TOTAL: u64 = 4 * 1024 * 1024;

/// How long a shutdown waits for the last bytes to be acknowledged before it
/// returns, so a dead path does not hold the caller.
pub const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

/// How long a dropped stream that was not acknowledged keeps its connection.
pub const DRAIN_ON_DROP: Duration = Duration::from_secs(5);

/// How long a browser client, having been sent everything, is given to end the
/// session itself.
pub const SESSION_LINGER: Duration = Duration::from_secs(2);

/// Close code of an ordinary end.
pub const CLOSE_NORMAL: u32 = 0;

/// Close code of a server that is shutting down.
pub const CLOSE_SHUTDOWN: u32 = 1;

/// ALPN of the browser profile: WebTransport over HTTP/3.
pub const H3_ALPN: &[u8] = b"h3";

/// Bidirectional streams of a browser session: the CONNECT request and the
/// session's one stream.
pub const WEBTRANSPORT_BIDI_STREAMS: u32 = 2;

/// Unidirectional streams of a browser session: HTTP/3 control, the two QPACK
/// streams and one of a reserved type.
pub const WEBTRANSPORT_UNI_STREAMS: u32 = 4;

/// Browsers require the datagram extension of an HTTP/3 server. A datagram that
/// arrives closes the connection.
pub const WEBTRANSPORT_DATAGRAM_BUFFER: usize = 1500;

// HTTP/3 error codes (RFC 9114 section 8.1).
pub const H3_NO_ERROR: u32 = 0x100;
pub const H3_GENERAL_PROTOCOL_ERROR: u32 = 0x101;
pub const H3_STREAM_CREATION_ERROR: u32 = 0x103;
pub const H3_CLOSED_CRITICAL_STREAM: u32 = 0x104;
pub const H3_MESSAGE_ERROR: u32 = 0x10e;

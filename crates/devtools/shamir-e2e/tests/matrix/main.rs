//! Client matrix over live servers. `session/`: session over the native
//! WebSocket listener, reconnect over WebSocket (also across TCP and
//! WebSocket), session and reconnect over plain loopback TCP, and the refusal of
//! a non-loopback plain address; session, reconnect, refusals and hostile
//! input over QUIC (`session/quic/`). `browser/` (T9-8a): session and reconnect over
//! the browser-profile WebSocket listener (`tls_no_export`, binding mode
//! 0x02, `Origin` required), key login included; session, refusals and hostile input over WebTransport
//! (`browser/webtransport/`). `ops/`: interactive
//! transactions, superuser and HMAC-signed operations, logout and kick,
//! revocations, the nesting limits, database REST, access settings carried by a
//! logical export, and data replies (`ops/data/`: computed numbers, dictionary delivery, a reply
//! over one frame, user dictionary, write refusals).

mod browser;
mod common;
mod numeric;
mod ops;
mod session;

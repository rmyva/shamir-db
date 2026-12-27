use napi::bindgen_prelude::*;
use napi::threadsafe_function::ThreadsafeFunction;
use napi_derive::napi;

/// Parameters of `ShamirClient.connectKey` / `connectKeyWs` / `connectKeyQuic`:
/// login with an enrolled Ed25519 key instead of a password.
///
/// The server identity pin is required: nothing is signed before the server
/// has proven that identity. A JavaScript `Buffer` cannot be wiped; only the
/// owned native copy of `privateKey` is zeroized.
#[napi(object, object_to_js = false)]
pub struct ConnectKeyOptions {
    /// Server host; only its first resolved address is used.
    pub host: String,
    /// Server port.
    pub port: u32,
    /// SNI hostname for TLS.
    pub server_name: String,
    /// Username (raw — server-side normalisation applies).
    pub username: String,
    /// Id of the enrolled key.
    pub kid: String,
    /// Ed25519 private key seed, exactly 32 bytes. Or give `publicKey` and
    /// `sign` instead.
    pub private_key: Option<Buffer>,
    /// Public key of the signer, exactly 32 bytes.
    pub public_key: Option<Buffer>,
    /// Resolves to the 64-byte Ed25519 signature of the bytes it is given.
    pub sign: Option<ThreadsafeFunction<Buffer, Promise<Buffer>, Buffer, Status, false>>,
    /// Required pin of the server identity, exactly 32 bytes.
    pub trusted_pin: Buffer,
    /// Listener authority as the server configures it; it is part of the
    /// signed challenge. Defaults to `host:port` as dialled.
    pub authority: Option<String>,
    /// Deadline (ms) for the TCP connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the whole login, DNS included.
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip.
    pub request_timeout_ms: Option<u32>,
}

/// Parameters of `ShamirClient.connectKeyPlain`: key login over plain TCP.
/// The core refuses any non-loopback address.
///
/// A JavaScript `Buffer` cannot be wiped; only the owned native copy of
/// `privateKey` is zeroized.
#[napi(object, object_to_js = false)]
pub struct ConnectKeyPlainOptions {
    /// Server host; only its first resolved address is used.
    pub host: String,
    /// Server port.
    pub port: u32,
    /// Username (raw — server-side normalisation applies).
    pub username: String,
    /// Id of the enrolled key.
    pub kid: String,
    /// Ed25519 private key seed, exactly 32 bytes. Or give `publicKey` and
    /// `sign` instead.
    pub private_key: Option<Buffer>,
    /// Public key of the signer, exactly 32 bytes.
    pub public_key: Option<Buffer>,
    /// Resolves to the 64-byte Ed25519 signature of the bytes it is given.
    pub sign: Option<ThreadsafeFunction<Buffer, Promise<Buffer>, Buffer, Status, false>>,
    /// Required pin of the server identity, exactly 32 bytes.
    pub trusted_pin: Buffer,
    /// Listener authority as the server configures it; it is part of the
    /// signed challenge. Defaults to `host:port` as dialled.
    pub authority: Option<String>,
    /// Deadline (ms) for the TCP connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the whole login, DNS included.
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip.
    pub request_timeout_ms: Option<u32>,
}

/// Parameters of `ShamirClient.connectKeyLocal`: key login over a local IPC
/// endpoint.
///
/// A JavaScript `Buffer` cannot be wiped; only the owned native copy of
/// `privateKey` is zeroized.
#[napi(object, object_to_js = false)]
pub struct ConnectKeyLocalOptions {
    /// Unix socket path or `\\.\pipe\name` Windows pipe, used as is.
    pub addr: String,
    /// Username (raw — server-side normalisation applies).
    pub username: String,
    /// Id of the enrolled key.
    pub kid: String,
    /// Ed25519 private key seed, exactly 32 bytes. Or give `publicKey` and
    /// `sign` instead.
    pub private_key: Option<Buffer>,
    /// Public key of the signer, exactly 32 bytes.
    pub public_key: Option<Buffer>,
    /// Resolves to the 64-byte Ed25519 signature of the bytes it is given.
    pub sign: Option<ThreadsafeFunction<Buffer, Promise<Buffer>, Buffer, Status, false>>,
    /// Required pin of the server identity, exactly 32 bytes.
    pub trusted_pin: Buffer,
    /// Listener address exactly as the server configures it; it is part of
    /// the signed challenge. Defaults to `addr`.
    pub authority: Option<String>,
    /// Deadline (ms) for the IPC connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the whole login.
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip.
    pub request_timeout_ms: Option<u32>,
}

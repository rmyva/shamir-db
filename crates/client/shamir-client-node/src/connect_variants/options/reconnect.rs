use napi_derive::napi;

/// Parameters of `client.reconnect` / `reconnectWs` / `reconnectQuic`. No
/// credential is needed: the session key held by the client proves the session.
#[napi(object)]
pub struct ReconnectOptions {
    /// Server host; only its first resolved address is used.
    pub host: String,
    /// Server port.
    pub port: u32,
    /// SNI hostname for TLS.
    pub server_name: String,
    /// Deadline (ms) for the TCP connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the whole reconnect, DNS included.
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip; defaults to the
    /// value of the session being continued.
    pub request_timeout_ms: Option<u32>,
}

/// Parameters of `client.reconnectPlain`. The core refuses any non-loopback
/// address.
#[napi(object)]
pub struct ReconnectPlainOptions {
    /// Server host; only its first resolved address is used.
    pub host: String,
    /// Server port.
    pub port: u32,
    /// Deadline (ms) for the TCP connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the whole reconnect, DNS included.
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip; defaults to the
    /// value of the session being continued.
    pub request_timeout_ms: Option<u32>,
}

/// Parameters of `client.reconnectWsBrowser`; the upgrade sends the `Origin`
/// the session was opened with.
#[napi(object)]
pub struct ReconnectWsBrowserOptions {
    /// Server host; only its first resolved address is used.
    pub host: String,
    /// Server port.
    pub port: u32,
    /// TLS server name the certificate is checked against.
    pub server_name: String,
    /// PEM bundle of trusted CAs for the TLS certificate check; defaults to
    /// the bundled WebPKI roots.
    pub ca_pem: Option<String>,
    /// Deadline (ms) for the TCP connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the whole reconnect, DNS included.
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip; defaults to the
    /// value of the session being continued.
    pub request_timeout_ms: Option<u32>,
}

/// Parameters of `client.reconnectLocal`.
#[napi(object)]
pub struct ReconnectLocalOptions {
    /// Unix socket path or `\\.\pipe\name` Windows pipe, used as is.
    pub addr: String,
    /// Deadline (ms) for the IPC connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the whole reconnect.
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip; defaults to the
    /// value of the session being continued.
    pub request_timeout_ms: Option<u32>,
}

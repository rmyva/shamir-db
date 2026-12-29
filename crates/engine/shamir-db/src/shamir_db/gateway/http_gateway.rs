//! Built-in network gateway for HTTP egress (slice 8c).
//!
//! One request, one connection, HTTP/1.1. The allowlist + SSRF guard runs
//! before any network I/O, and the connection goes only to the addresses the
//! guard validated. Redirects are returned to the guest, never followed, and
//! proxy environment variables are never read.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Uri};
use percent_encoding::percent_decode_str;
use rustls::ClientConfig;
use shamir_engine::function::{
    check_url_allowed_resolved, HttpRequest, HttpResponse, NetGateway, NetGatewayError, ResolvedPin,
};

use super::http_exchange;

/// Budget of a whole request: DNS, connection, TLS and the response body.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Far below the size at which `HeaderMap` panics.
const REQUEST_HEADER_LIMIT: usize = 1024;

/// Connection-level headers: the transport owns message framing, so a guest
/// value could only contradict it.
const TRANSPORT_HEADERS: [HeaderName; 7] = [
    header::CONNECTION,
    header::CONTENT_LENGTH,
    header::EXPECT,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

/// Reject CR, LF, other C0 controls (tab excepted) and DEL in guest strings
/// (RV-DB-C9444758, header/request-line injection).
fn reject_control_chars(field: &str, label: &str) -> Result<(), String> {
    for &b in field.as_bytes() {
        let bad = b == 0x7F || (b < 0x20 && b != b'\t');
        if bad {
            return Err(format!(
                "egress: invalid control character (0x{b:02X}) in {label}"
            ));
        }
    }
    Ok(())
}

/// The guest's request in typed form, built before any DNS or network work.
#[derive(Debug)]
pub(crate) struct PreparedRequest {
    method: Method,
    target: Uri,
    https: bool,
    headers: HeaderMap,
    body: Bytes,
}

/// Validate every guest-controlled string and build the typed request.
pub(crate) fn prepare_request(req: HttpRequest) -> Result<PreparedRequest, String> {
    reject_control_chars(&req.url, "url")?;
    reject_control_chars(&req.method, "request method")?;
    let method = Method::from_bytes(req.method.as_bytes())
        .map_err(|_| "egress: invalid request method".to_string())?;
    if method == Method::CONNECT {
        return Err("egress: request method CONNECT is not supported".to_string());
    }

    if req.headers.len() > REQUEST_HEADER_LIMIT {
        return Err(format!(
            "egress: more than {REQUEST_HEADER_LIMIT} request headers"
        ));
    }
    let mut headers = HeaderMap::new();
    for (name, value) in &req.headers {
        reject_control_chars(name, "header name")?;
        reject_control_chars(value, "header value")?;
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| "egress: invalid header name".to_string())?;
        // The value may be a secret: never echo it.
        let value = HeaderValue::from_bytes(value.as_bytes())
            .map_err(|_| format!("egress: invalid header value of {name}"))?;
        if !TRANSPORT_HEADERS.contains(&name) {
            headers.append(name, value);
        }
    }

    // Split exactly like the guard's `parse_url`: the authority runs to the
    // first '/', '?' or '#', userinfo to its last '@'.
    let (scheme, rest) = req
        .url
        .split_once("://")
        .ok_or_else(|| "egress: invalid URL (no scheme)".to_string())?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let tail = tail.split('#').next().unwrap_or_default();
    let target = if tail.starts_with('/') {
        tail.to_string()
    } else {
        format!("/{tail}")
    };
    let target = target
        .parse::<Uri>()
        .map_err(|_| "egress: invalid path or query in url".to_string())?;

    if let Some((userinfo, _)) = authority.rsplit_once('@') {
        if !headers.contains_key(header::AUTHORIZATION) {
            headers.insert(header::AUTHORIZATION, basic_authorization(userinfo)?);
        }
    }
    for (name, value) in [
        (header::ACCEPT, HeaderValue::from_static("*/*")),
        (header::USER_AGENT, HeaderValue::from_static("shamir-db")),
    ] {
        headers.entry(name).or_insert(value);
    }
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    if !req.body.is_empty() || [Method::POST, Method::PUT, Method::PATCH].contains(&method) {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(req.body.len()));
    }

    Ok(PreparedRequest {
        method,
        target,
        https: scheme == "https",
        headers,
        body: Bytes::from(req.body),
    })
}

fn basic_authorization(userinfo: &str) -> Result<HeaderValue, String> {
    let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
    let mut credentials: Vec<u8> = percent_decode_str(user).collect();
    credentials.push(b':');
    credentials.extend(percent_decode_str(password));
    let mut value = HeaderValue::from_str(&format!("Basic {}", BASE64.encode(credentials)))
        .map_err(|_| "egress: invalid credentials in url".to_string())?;
    value.set_sensitive(true);
    Ok(value)
}

/// `Host` value for the guarded host; the port only when it is not the default.
///
/// A guest's own `Host` must name the same host: another one behind the same
/// address would bypass the allowlist.
pub(crate) fn host_header(
    pin: &ResolvedPin,
    https: bool,
    guest: &HeaderMap,
) -> Result<HeaderValue, NetGatewayError> {
    let host = if pin.host.contains(':') {
        format!("[{}]", pin.host)
    } else {
        pin.host.clone()
    };
    let with_port = format!("{host}:{}", pin.port);
    let default_port = if https { 443 } else { 80 };
    let bare = (pin.port == default_port).then_some(host);
    let same = |value: &HeaderValue| {
        [Some(&with_port), bare.as_ref()]
            .into_iter()
            .flatten()
            .any(|own| value.as_bytes().eq_ignore_ascii_case(own.as_bytes()))
    };
    if !guest.get_all(header::HOST).iter().all(same) {
        return Err(NetGatewayError::NotAllowed(
            "egress: the Host header differs from the host of the url".to_string(),
        ));
    }
    let host = bare.unwrap_or(with_port);
    HeaderValue::from_str(&host)
        .map_err(|_| NetGatewayError::Transport("egress: invalid host in url".to_string()))
}

/// Network gateway with a built-in HTTP/1.1 client.
///
/// Holds an allowlist of host patterns. Empty allowlist = deny everything.
pub struct HttpNetGateway {
    allowlist: Vec<String>,
    response_limit: NonZeroUsize,
    /// `None` = the certificates the operating system trusts.
    tls: Option<Arc<ClientConfig>>,
}

impl HttpNetGateway {
    /// Creates a gateway with a 16 MiB maximum response body.
    pub fn new(allowlist: Vec<String>) -> Self {
        Self::with_response_limit(allowlist, NonZeroUsize::new(16 * 1024 * 1024).unwrap())
    }

    /// Creates a gateway with an explicit positive response-body limit in bytes.
    pub fn with_response_limit(allowlist: Vec<String>, response_limit: NonZeroUsize) -> Self {
        Self {
            allowlist,
            response_limit,
            tls: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_tls_config(mut self, tls: Arc<ClientConfig>) -> Self {
        self.tls = Some(tls);
        self
    }

    #[cfg(test)]
    pub(crate) fn response_limit(&self) -> usize {
        self.response_limit.get()
    }

    /// Send a prepared request to the addresses the guard validated, and only
    /// to them: no second DNS lookup exists (finding 2c, DNS rebinding).
    pub(crate) async fn send_pinned(
        &self,
        prepared: PreparedRequest,
        pin: &ResolvedPin,
    ) -> Result<HttpResponse, NetGatewayError> {
        let PreparedRequest {
            method,
            target,
            https,
            mut headers,
            body,
        } = prepared;
        let host = host_header(pin, https, &headers)?;
        headers.insert(header::HOST, host);
        let mut request = Request::new(Full::new(body));
        *request.method_mut() = method;
        *request.uri_mut() = target;
        *request.headers_mut() = headers;

        let limit = self.response_limit.get();
        let stream = http_exchange::connect(pin).await?;
        if !https {
            return http_exchange::exchange(stream, request, limit).await;
        }
        let tls = match &self.tls {
            Some(tls) => Arc::clone(tls),
            None => http_exchange::system_tls().await?,
        };
        let stream = http_exchange::start_tls(stream, tls, &pin.host).await?;
        http_exchange::exchange(stream, request, limit).await
    }
}

#[async_trait]
impl NetGateway for HttpNetGateway {
    async fn fetch(&self, req: HttpRequest) -> Result<HttpResponse, NetGatewayError> {
        let url = req.url.clone();
        // Before the guard, so nothing touches DNS for a malformed request.
        let prepared = prepare_request(req).map_err(NetGatewayError::Transport)?;
        let work = async {
            let pin = check_url_allowed_resolved(&url, &self.allowlist).await?;
            self.send_pinned(prepared, &pin).await
        };
        // Dropping `work` closes the connection.
        tokio::time::timeout(REQUEST_TIMEOUT, work)
            .await
            .unwrap_or_else(|_| {
                Err(NetGatewayError::Transport(format!(
                    "egress: request timed out after {} s",
                    REQUEST_TIMEOUT.as_secs()
                )))
            })
    }
}

//! One HTTP/1.1 exchange over one connection: connect, TLS, send, receive.

use std::error::Error;
use std::fmt::Write as _;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::stream::FuturesUnordered;
use futures::StreamExt;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Incoming};
use hyper::client::conn::http1;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use shamir_engine::function::{HttpResponse, NetGatewayError, ResolvedPin};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::OnceCell;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

/// Head start of each address over the next one.
const CONNECT_STAGGER: Duration = Duration::from_millis(250);
/// Bounds of the response status line and headers: bytes and fields.
const HEADER_LIMIT: usize = 1024 * 1024;
const HEADER_COUNT_LIMIT: usize = 1024;

/// Trusted certificates of the operating system, read once per process.
/// Finding none is not kept: the next request tries again. Certificates that
/// could not be read next to usable ones are logged and stay out until a restart.
static SYSTEM_TLS: OnceCell<Arc<ClientConfig>> = OnceCell::const_new();

/// hyper and rustls keep the reason in the source chain.
fn transport_error(what: &str, error: &dyn Error) -> NetGatewayError {
    let mut message = format!("egress: {what}: {error}");
    let mut source = error.source();
    while let Some(inner) = source {
        let _ = write!(message, ": {inner}");
        source = inner.source();
    }
    NetGatewayError::Transport(message)
}

/// Connect to the first validated address that answers.
pub(super) async fn connect(pin: &ResolvedPin) -> Result<TcpStream, NetGatewayError> {
    if pin.pinned_ips.is_empty() {
        return Err(NetGatewayError::Transport(
            "egress: no validated address to connect to".to_string(),
        ));
    }
    let port = pin.port;
    let addresses = pin
        .pinned_ips
        .iter()
        .map(|ip| SocketAddr::new(*ip, port))
        .collect::<Vec<_>>();
    let stream = connect_ordered(addresses, TcpStream::connect)
        .await
        .map_err(|error| transport_error("connection failed", &error))?;
    Ok(stream)
}

/// Race addresses in their supplied order; any failed attempt starts the next
/// address immediately, or the next starts after the stagger while earlier
/// attempts remain active.
pub(crate) async fn connect_ordered<T, I, D, Fut>(addresses: I, mut dial: D) -> std::io::Result<T>
where
    I: IntoIterator<Item = SocketAddr>,
    D: FnMut(SocketAddr) -> Fut,
    Fut: Future<Output = std::io::Result<T>>,
{
    let mut addresses = addresses.into_iter();
    let mut next_address = addresses.next();
    let mut attempts = FuturesUnordered::new();
    let mut last_started = tokio::time::Instant::now();
    let mut launch_next = next_address.is_some();
    let mut last_error = None;

    loop {
        if launch_next {
            if let Some(address) = next_address.take() {
                attempts.push(dial(address));
                last_started = tokio::time::Instant::now();
                next_address = addresses.next();
            }
            launch_next = false;
        }

        if attempts.is_empty() {
            return Err(last_error.unwrap_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "no validated address to connect to",
                )
            }));
        }

        tokio::select! {
            biased;
            result = attempts.next() => {
                match result {
                    Some(Ok(stream)) => return Ok(stream),
                    Some(Err(error)) => {
                        last_error = Some(error);
                        launch_next = next_address.is_some();
                    }
                    None => continue,
                }
            }
            _ = tokio::time::sleep_until(last_started + CONNECT_STAGGER), if next_address.is_some() => {
                launch_next = true;
            }
        }
    }
}

/// Client configuration that trusts what the operating system trusts.
pub(crate) async fn system_tls() -> Result<Arc<ClientConfig>, NetGatewayError> {
    if let Some(config) = SYSTEM_TLS.get() {
        return Ok(Arc::clone(config));
    }
    let failed = |error| transport_error("loading trusted certificates failed", &error);
    // A task of its own: a cancelled request does not throw the read away.
    tokio::spawn(async move {
        SYSTEM_TLS
            .get_or_try_init(|| async {
                tokio::task::spawn_blocking(load_system_tls)
                    .await
                    .map_err(failed)?
            })
            .await
            .cloned()
    })
    .await
    .map_err(failed)?
}

fn load_system_tls() -> Result<Arc<ClientConfig>, NetGatewayError> {
    let loaded = rustls_native_certs::load_native_certs();
    for error in &loaded.errors {
        log::warn!("egress: reading trusted certificates: {error}");
    }
    let mut roots = RootCertStore::empty();
    let (added, rejected) = roots.add_parsable_certificates(loaded.certs);
    if rejected > 0 {
        log::warn!("egress: loaded {added} trusted certificate(s), rejected {rejected}");
    }
    if roots.is_empty() {
        return Err(NetGatewayError::Transport(
            "egress: this host has no trusted certificates, https is unavailable".to_string(),
        ));
    }
    tls_config(roots)
}

/// Client configuration for the given roots, on the workspace's crypto library.
pub(crate) fn tls_config(roots: RootCertStore) -> Result<Arc<ClientConfig>, NetGatewayError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| transport_error("TLS configuration failed", &error))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// TLS handshake that verifies the certificate against the URL host.
pub(super) async fn start_tls(
    stream: TcpStream,
    config: Arc<ClientConfig>,
    host: &str,
) -> Result<TlsStream<TcpStream>, NetGatewayError> {
    let name = ServerName::try_from(host.to_string())
        .map_err(|error| transport_error("invalid TLS server name", &error))?;
    TlsConnector::from(config)
        .connect(name, stream)
        .await
        .map_err(|error| transport_error("TLS handshake failed", &error))
}

/// Send one request and receive its response within `limit` body bytes.
///
/// The connection is driven inside this future, so dropping it closes the socket.
pub(super) async fn exchange<S>(
    stream: S,
    request: Request<Full<Bytes>>,
    limit: usize,
) -> Result<HttpResponse, NetGatewayError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut sender, connection) = http1::Builder::new()
        // The buffer bound alone lets a head through that ends within one read.
        .max_buf_size(HEADER_LIMIT)
        .max_header_size(HEADER_LIMIT)
        .max_headers(HEADER_COUNT_LIMIT)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|error| transport_error("request failed", &error))?;
    let reply = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|error| transport_error("request failed", &error))?;
        receive(response, limit).await
    };
    tokio::pin!(connection, reply);
    tokio::select! {
        result = &mut reply => return result,
        // A connection error reaches `reply` through its channels.
        _ = &mut connection => {}
    }
    reply.await
}

async fn receive(
    response: Response<Incoming>,
    limit: usize,
) -> Result<HttpResponse, NetGatewayError> {
    let too_large =
        || NetGatewayError::Transport(format!("egress: response body exceeds {limit} bytes"));
    let (parts, mut incoming) = response.into_parts();
    if incoming.size_hint().lower() > limit as u64 {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(frame) = incoming.frame().await {
        let frame = frame.map_err(|error| transport_error("response body failed", &error))?;
        if let Ok(data) = frame.into_data() {
            if data.len() > limit - body.len() {
                return Err(too_large());
            }
            body.extend_from_slice(&data);
        }
    }
    let headers = parts
        .headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_string(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    Ok(HttpResponse {
        status: parts.status.as_u16(),
        headers,
        body,
    })
}

//! One HTTP/1.1 exchange over one connection: connect, TLS, send, receive.

use std::error::Error;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::future::select_ok;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Incoming};
use hyper::client::conn::http1;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use rustls::client::danger::ServerCertVerifier;
use rustls::client::Resumption;
#[cfg(test)]
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::ServerName;
use rustls::ClientConfig;
#[cfg(test)]
use rustls::RootCertStore;
use shamir_engine::function::{HttpResponse, NetGatewayError, ResolvedPin};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{oneshot, OnceCell, Semaphore};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

/// Head start of each address over the next one.
const CONNECT_STAGGER: Duration = Duration::from_millis(250);
/// Bounds of the response status line and headers: bytes and fields.
const HEADER_LIMIT: usize = 1024 * 1024;
const HEADER_COUNT_LIMIT: usize = 1024;

/// Cached platform-backed TLS client configuration.
/// A failed load is not kept: the next request tries again.
static SYSTEM_TLS: OnceCell<Arc<ClientConfig>> = OnceCell::const_new();
/// Platform verification blocks its thread, sometimes on the network, so each handshake
/// takes a blocking thread; the runtime has 512 and storage needs them too.
pub(crate) const TLS_HANDSHAKE_LIMIT: usize = 64;
static TLS_HANDSHAKES: Semaphore = Semaphore::const_new(TLS_HANDSHAKE_LIMIT);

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
    let attempts = pin.pinned_ips.iter().zip(0u32..).map(|(ip, order)| {
        let address = SocketAddr::new(*ip, port);
        Box::pin(async move {
            tokio::time::sleep(CONNECT_STAGGER * order).await;
            TcpStream::connect(address).await
        })
    });
    let (stream, _) = select_ok(attempts)
        .await
        .map_err(|error| transport_error("connection failed", &error))?;
    Ok(stream)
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
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier =
        rustls_platform_verifier::Verifier::new(provider).map_err(|error| match error {
            rustls::Error::General(reason)
                if reason == "No CA certificates were loaded from the system" =>
            {
                NetGatewayError::Transport(format!(
                    "egress: this host has no trusted certificates, https is unavailable: {reason}"
                ))
            }
            error => transport_error("loading trusted certificates failed", &error),
        })?;
    client_config(Arc::new(verifier))
}

/// Client configuration around one verifier. A resumed session would skip the
/// verifier and miss a later revocation, so sessions are not kept.
pub(crate) fn client_config(
    verifier: Arc<dyn ServerCertVerifier>,
) -> Result<Arc<ClientConfig>, NetGatewayError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| transport_error("TLS configuration failed", &error))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config.resumption = Resumption::disabled();
    Ok(Arc::new(config))
}

/// Client configuration for the given roots, on the workspace's crypto library.
#[cfg(test)]
pub(crate) fn tls_config(roots: RootCertStore) -> Result<Arc<ClientConfig>, NetGatewayError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
        .build()
        .map_err(|error| transport_error("TLS configuration failed", &error))?;
    client_config(verifier)
}

/// TLS handshake that verifies the certificate against the URL host.
/// cancel-safe: yes (dropping this future drops the cancellation sender; the
/// blocking task selects cancellation before the handshake and closes its stream).
pub(super) async fn start_tls(
    stream: TcpStream,
    config: Arc<ClientConfig>,
    host: &str,
) -> Result<TlsStream<TcpStream>, NetGatewayError> {
    let name = ServerName::try_from(host.to_string())
        .map_err(|error| transport_error("invalid TLS server name", &error))?;
    let permit = TLS_HANDSHAKES
        .acquire()
        .await
        .map_err(|error| transport_error("TLS handshake admission failed", &error))?;
    let handle = tokio::runtime::Handle::current();
    let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
    let task = tokio::task::spawn_blocking(move || {
        // Hold admission through the whole handshake, including cancellation cleanup.
        let _permit = permit;
        handle.block_on(async move {
            tokio::select! {
                biased;
                // The caller drops this sender on timeout/cancellation, closing the owned socket.
                _ = cancel_rx => Err(NetGatewayError::Transport(
                    "egress: TLS handshake cancelled".to_string(),
                )),
                result = TlsConnector::from(config).connect(name, stream) => {
                    result.map_err(|error| transport_error("TLS handshake failed", &error))
                }
            }
        })
    });
    let result = task
        .await
        .map_err(|error| transport_error("TLS handshake task failed", &error))?;
    // If this future is dropped while awaiting the task, dropping cancel_tx signals the worker.
    drop(cancel_tx);
    result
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

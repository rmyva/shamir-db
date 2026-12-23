//! TLS acceptance fixture: real server config from the crate's PEM
//! producer, a real app-authenticated connector as the accepted control,
//! hostile seeds captured from this crate's own `TlsConnector` writer, and
//! typed outcomes for the mutated flights.

use std::time::Duration;

use shamir_transport_tcp::tls::{
    extract_tls_exporter, make_client_config_app_authenticated, make_server_config_from_pem,
    AppLayerServerAuth,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// Server name the connector dials (matches the fixture certificate SAN).
pub(crate) fn server_name() -> rustls::pki_types::ServerName<'static> {
    rustls::pki_types::ServerName::try_from(String::from("localhost")).expect("fixture server name")
}

/// Two-second deadline per phase, mirroring the accept-loop handshake wrap.
/// An expiry here is a typed test failure, never a refusal.
pub(crate) const HANDSHAKE_BOUND: Duration = Duration::from_secs(2);

/// Typed outcome of one hostile ClientHello exchange. There is no timeout
/// variant: the two-second watchdog expiry panics with the case name and
/// input hex inside `accept_hostile`.
pub(crate) enum AcceptOutcome {
    /// The acceptor completed the TLS 1.3 handshake.
    Accepted,
    /// The acceptor returned a handshake error. The hostile writer's
    /// half-close error, if any, is retained here as a diagnostic; it is
    /// never treated as the refusal itself.
    Refused { writer_diagnostic: Option<String> },
}

/// Real TLS listener fixture with matched server and client configs.
pub(crate) struct TlsFixture {
    acceptor: TlsAcceptor,
    connector: TlsConnector,
    listener: TcpListener,
    /// The bound loopback address.
    pub(crate) addr: std::net::SocketAddr,
}

/// Builds the fixture from the crate's own PEM producer.
pub(crate) async fn fixture() -> TlsFixture {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let cert = dir.path().join("cert.pem");
    let key = dir.path().join("key.pem");
    let pem_paths = (cert.clone(), key.clone());
    tokio::task::spawn_blocking(move || {
        crate::tls::load_or_generate(&pem_paths.0, &pem_paths.1, vec![String::from("localhost")])
            .expect("generate self-signed PEMs")
    })
    .await
    .expect("spawn_blocking join");
    let cert_pem = std::fs::read_to_string(&cert).expect("read cert pem");
    let key_pem = std::fs::read_to_string(&key).expect("read key pem");
    let server_config = make_server_config_from_pem(&cert_pem, &key_pem).expect("server config");
    let client_config = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())
        .expect("client config");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("bound addr");
    TlsFixture {
        acceptor: TlsAcceptor::from(server_config),
        connector: TlsConnector::from(client_config),
        listener,
        addr,
    }
}

/// Runs the real handshake control: the connector must complete TLS 1.3 and
/// the server side must extract the exporter.
pub(crate) async fn accepted_control(f: &TlsFixture) {
    let client_stream = TcpStream::connect(f.addr).await.expect("connect");
    let server_stream = f.listener.accept().await.expect("accept").0;
    let client = tokio::time::timeout(
        HANDSHAKE_BOUND,
        f.connector.connect(server_name(), client_stream),
    );
    let server = tokio::time::timeout(HANDSHAKE_BOUND, f.acceptor.accept(server_stream));
    let (client_result, server_result) = tokio::join!(client, server);
    let client_tls = client_result
        .expect("case accepted_control: client handshake deadline; hex (real handshake)")
        .expect("client handshake");
    let server_tls = server_result
        .expect("case accepted_control: server handshake deadline; hex (real handshake)")
        .expect("server handshake");
    let exporter = extract_tls_exporter(&server_tls).expect("tls exporter");
    assert_ne!(exporter, [0u8; 32], "exporter must be real keying material");
    let _ = client_tls.into_inner();
}

/// Captures one real ClientHello flight produced by this crate's
/// `TlsConnector` writer: the connector dials a raw sink listener and the
/// first TLS record it writes is read back. No record offsets or byte
/// literals are handwritten — the framing is parsed from the produced
/// bytes (content type, version, 16-bit declared length, payload).
pub(crate) async fn producer_flight(f: &TlsFixture) -> Vec<u8> {
    let sink = TcpListener::bind("127.0.0.1:0").await.expect("bind sink");
    let sink_addr = sink.local_addr().expect("sink addr");
    let client_stream = TcpStream::connect(sink_addr).await.expect("connect sink");
    let connector = f.connector.clone();
    // The connector stalls once the ClientHello is out (the sink never
    // answers), so the write is complete as soon as the first record is
    // readable; the stalled future is aborted with the task and its
    // outcome is diagnosed below, never silently discarded.
    let writer = tokio::spawn(async move {
        tokio::time::timeout(
            HANDSHAKE_BOUND,
            connector.connect(server_name(), client_stream),
        )
        .await
    });
    let (mut server_side, _) = sink.accept().await.expect("sink accept");
    let mut header = [0u8; 5];
    tokio::time::timeout(HANDSHAKE_BOUND, server_side.read_exact(&mut header))
        .await
        .expect("case producer_flight: record header deadline")
        .expect("read record header");
    let declared = u16::from_be_bytes([header[3], header[4]]) as usize;
    let mut payload = vec![0u8; declared];
    tokio::time::timeout(HANDSHAKE_BOUND, server_side.read_exact(&mut payload))
        .await
        .expect("case producer_flight: record payload deadline")
        .expect("read record payload");
    writer.abort();
    // Diagnose the connector writer outcome: only the deliberate abort
    // (join cancellation) is expected; a write error or a handshake
    // deadline expiry means the captured flight is not trustworthy.
    match writer.await {
        Ok(Ok(Ok(_tls))) => panic!("producer_flight: connector handshake completed unexpectedly"),
        Ok(Ok(Err(error))) => panic!("producer_flight: connector write failed: {error}"),
        Ok(Err(_elapsed)) => panic!(
            "producer_flight: connector hit the 2s handshake deadline before the record was \
             captured"
        ),
        Err(join_error) if join_error.is_cancelled() => {}
        Err(join_error) => panic!("producer_flight: connector writer task panicked: {join_error}"),
    }
    let mut flight = header.to_vec();
    flight.extend_from_slice(&payload);
    flight
}

/// Parses the record framing of `flight` and returns the payload span, so
/// mutations address real producer bytes rather than handwritten offsets.
pub(crate) fn record_payload_span(flight: &[u8]) -> (usize, usize) {
    assert!(
        flight.len() >= 5,
        "producer flight must carry a full 5-byte record header"
    );
    let declared = u16::from_be_bytes([flight[3], flight[4]]) as usize;
    let start = 5;
    let end = start + declared;
    assert!(
        end <= flight.len(),
        "producer flight payload must match its declared record length"
    );
    (start, end)
}

/// Hex-encodes at most the first 128 bytes for failure messages.
pub(crate) fn hex_head(input: &[u8]) -> String {
    let end = input.len().min(128);
    let mut out = String::new();
    for byte in &input[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Feeds `payload` as the whole ClientHello flight and reports the typed
/// acceptance outcome. The writer half-closes after the write, exactly like
/// a hostile peer that stops talking. A two-second watchdog expiry is a
/// typed test failure naming the case and the input hex, never a refusal.
pub(crate) async fn accept_hostile(f: &TlsFixture, case: &str, payload: &[u8]) -> AcceptOutcome {
    let client_stream = TcpStream::connect(f.addr).await.expect("connect");
    let server_stream = f.listener.accept().await.expect("accept").0;
    let accept_future = f.acceptor.accept(server_stream);
    let write = async {
        let mut writer = client_stream;
        writer.write_all(payload).await?;
        writer.shutdown().await?;
        Ok::<(), std::io::Error>(())
    };
    let (accept_result, write_result) =
        tokio::join!(tokio::time::timeout(HANDSHAKE_BOUND, accept_future), write);
    match accept_result {
        Err(_) => panic!(
            "case {case}: handshake exceeded the 2s deadline (watchdog expiry is a test \
             failure, not a refusal); writer result {:?}; hex {}",
            write_result,
            hex_head(payload)
        ),
        Ok(Ok(_tls)) => match write_result {
            Ok(()) => AcceptOutcome::Accepted,
            Err(writer_error) => panic!(
                "case {case}: hostile-client writer failed (io error {writer_error}) after an \
                 accepted TLS handshake: a client write error must not mask or stand in for a \
                 handshake refusal; hex {}",
                hex_head(payload)
            ),
        },
        Ok(Err(_accept_error)) => AcceptOutcome::Refused {
            writer_diagnostic: write_result
                .err()
                .map(|writer_error| format!("hostile-client writer io error: {writer_error}")),
        },
    }
}

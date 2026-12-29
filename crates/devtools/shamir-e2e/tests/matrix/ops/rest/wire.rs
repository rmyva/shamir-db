//! Hand-signed requests: the proof binds what is sent, only the REST handle
//! serves, and the listener's limits and shutdown hold.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use shamir_client::{Client, ClientError};
use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::crypto::sha256;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_connect::server::rest_nonce::layout::{
    encode_authorization_header, encode_request_id_header, encode_rest_proof_header,
    HEADER_AUTHORIZATION, HEADER_SHAMIR_PROOF, HEADER_SHAMIR_REQUEST_ID, HEADER_SHAMIR_REST_NONCE,
    REST_CONTENT_TYPE, REST_PING_PATH, REST_REQUEST_PATH,
};
use shamir_connect::server::rest_nonce::nonce::RestNonce;
use shamir_connect::server::rest_nonce::transcript::{
    build_rest_request_proof_transcript, RestRequestProofFields,
};
use shamir_query_builder::wire::admin::{issue_rest_nonces, open_rest_session};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_response;
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_scram_test_support::{v2_scram_exchange, HeldSession};
use shamir_transport_tcp::tls::extract_tls_exporter;

use super::fixture::{boot, Settings};
use crate::common::{assert_disconnected, options, tls_connect, PASSWORD, USERNAME};

/// Hang bound of one awaited step.
const BOUND: Duration = Duration::from_secs(60);

/// A hand-held stream session, the control connection of its REST session.
struct Control {
    tls: TlsStream<TcpStream>,
    session: HeldSession,
    next_request: u32,
}

/// The REST session of a [`Control`].
struct Grant {
    handle: SessionHandle,
    generation: u64,
    generation_nonce: [u8; 32],
}

impl Control {
    async fn connect(addr: SocketAddr) -> Self {
        let mut tls = tls_connect(addr).await;
        let exporter = extract_tls_exporter(&tls).expect("TLS exporter");
        let session = v2_scram_exchange(&mut tls, USERNAME, PASSWORD, exporter).await;
        Self {
            tls,
            session,
            next_request: 1,
        }
    }

    async fn call(&mut self, request: &DbRequest) -> DbResponse {
        let body = wire_encode(request).expect("encode request");
        let frame = self.session.request(self.next_request, body);
        self.next_request += 1;
        let len = u32::try_from(frame.len()).expect("frame length");
        self.tls.write_all(&len.to_be_bytes()).await.expect("send");
        self.tls.write_all(&frame).await.expect("send");
        self.tls.flush().await.expect("flush");
        let len = self.tls.read_u32().await.expect("reply length");
        let mut reply = vec![0; len as usize];
        self.tls.read_exact(&mut reply).await.expect("reply");
        let envelope = ResponseEnvelope::from_msgpack(&reply).expect("response envelope");
        decode_db_response(&envelope.res).expect("response")
    }

    async fn open_rest(&mut self, authority: &str) -> Grant {
        let reply = self.call(&open_rest_session(authority)).await;
        let DbResponse::RestSessionOpened {
            handle,
            generation,
            generation_nonce,
            ..
        } = reply
        else {
            panic!("expected RestSessionOpened, got {reply:?}");
        };
        let handle: [u8; 32] = handle.as_slice().try_into().expect("32-byte handle");
        Grant {
            handle: SessionHandle::from_bytes(handle),
            generation,
            generation_nonce: generation_nonce
                .as_slice()
                .try_into()
                .expect("32-byte generation nonce"),
        }
    }

    async fn nonce(&mut self) -> [u8; 32] {
        let reply = self.call(&issue_rest_nonces(1)).await;
        let DbResponse::RestNoncesIssued { nonces, .. } = reply else {
            panic!("expected RestNoncesIssued, got {reply:?}");
        };
        nonces.as_slice().try_into().expect("one 32-byte nonce")
    }
}

/// The proof fields of a canonical `POST /shamir/v1/request`.
fn fields(grant: &Grant, authority: &str, nonce: [u8; 32], body: &[u8]) -> RestRequestProofFields {
    RestRequestProofFields {
        handle_digest: grant.handle.digest(),
        generation: grant.generation,
        generation_nonce: grant.generation_nonce,
        request_nonce: nonce,
        audience: format!("rest:{authority}"),
        authority: authority.to_owned(),
        method: "POST".to_owned(),
        path: REST_REQUEST_PATH.to_owned(),
        content_type: REST_CONTENT_TYPE.to_owned(),
        request_id: 1,
        body_sha256: sha256(body),
    }
}

/// The head of a `POST /shamir/v1/request` to `authority` with a proof over
/// `signed`, without the blank line.
fn head(
    authority: &str,
    handle: &SessionHandle,
    signed: &RestRequestProofFields,
    signer: &HolderSigner,
    content_length: usize,
) -> String {
    let proof = signer.prove(&build_rest_request_proof_transcript(signed));
    format!(
        "POST {REST_REQUEST_PATH} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\
         Content-Type: {REST_CONTENT_TYPE}\r\nContent-Length: {content_length}\r\n\
         {HEADER_AUTHORIZATION}: {}\r\n{HEADER_SHAMIR_REST_NONCE}: {}\r\n\
         {HEADER_SHAMIR_PROOF}: {}\r\n{HEADER_SHAMIR_REQUEST_ID}: {}\r\n",
        encode_authorization_header(handle),
        RestNonce::from_bytes(signed.request_nonce).to_wire_string(),
        encode_rest_proof_header(&proof),
        encode_request_id_header(signed.request_id),
    )
}

fn message(head: &str, body: &[u8]) -> Vec<u8> {
    let mut message = format!("{head}\r\n").into_bytes();
    message.extend_from_slice(body);
    message
}

/// The status of the reply, or `None` when the connection closed without one.
async fn status<R: AsyncRead + Unpin>(reader: &mut R) -> Option<u16> {
    let mut reply = Vec::new();
    // The server may close without close_notify; what arrived stays in `reply`.
    let _ = tokio::time::timeout(BOUND, reader.read_to_end(&mut reply))
        .await
        .expect("the server closes the connection");
    std::str::from_utf8(reply.get(9..12)?).ok()?.parse().ok()
}

async fn exchange(authority: &str, message: &[u8]) -> Option<u16> {
    let mut tls = tls_connect(authority.parse().expect("socket address")).await;
    tls.write_all(message).await.expect("send");
    tls.flush().await.expect("flush");
    status(&mut tls).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_proof_binds_what_is_sent() {
    let fixture = boot(Settings::default()).await;
    let authority = fixture.authority.as_str();
    let mut control = Control::connect(fixture.tcp).await;
    let grant = control.open_rest(authority).await;
    let nonce = control.nonce().await;
    let signer = control.session.signer();
    let body = wire_encode(&DbRequest::Ping).expect("encode ping");
    let canonical = fields(&grant, authority, nonce, &body);
    let good = head(authority, &grant.handle, &canonical, &signer, body.len());

    let mut method = canonical.clone();
    method.method = "PUT".to_owned();
    let mut path = canonical.clone();
    path.path = REST_PING_PATH.to_owned();
    let mut other_authority = canonical.clone();
    other_authority.authority = "127.0.0.1:1".to_owned();
    let mut audience = canonical.clone();
    audience.audience = "rest:127.0.0.1:1".to_owned();
    for (what, signed) in [
        ("method", method),
        ("path", path),
        ("authority", other_authority),
        ("audience", audience),
    ] {
        let altered = head(authority, &grant.handle, &signed, &signer, body.len());
        let got = exchange(authority, &message(&altered, &body)).await;
        assert_eq!(got, Some(401), "{what}");
    }
    let got = exchange(authority, &message(&good, &[0x01])).await;
    assert_eq!(got, Some(401), "body");

    // The stream session's handle names another audience.
    let stream_handle = control.session.handle();
    let mut stream = canonical.clone();
    stream.handle_digest = stream_handle.digest();
    let by_stream = head(authority, &stream_handle, &stream, &signer, body.len());
    let got = exchange(authority, &message(&by_stream, &body)).await;
    assert_eq!(got, Some(401), "stream handle");

    let doubled = format!("{good}{HEADER_SHAMIR_PROOF}: AA\r\n");
    let got = exchange(authority, &message(&doubled, &body)).await;
    assert_eq!(got, Some(400), "duplicate proof header");

    // No refusal burnt the nonce; its one use does.
    let request = message(&good, &body);
    assert_eq!(exchange(authority, &request).await, Some(200));
    assert_eq!(exchange(authority, &request).await, Some(401), "replay");

    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unproven_request_does_not_keep_the_session_alive() {
    let fixture = boot(Settings::default()).await;
    let authority = fixture.authority.as_str();
    let mut control = Control::connect(fixture.tcp).await;
    let grant = control.open_rest(authority).await;
    let nonce = control.nonce().await;
    let signer = control.session.signer();
    let body = wire_encode(&DbRequest::Ping).expect("encode ping");
    let canonical = fields(&grant, authority, nonce, &body);
    let mut made_up = canonical.clone();
    made_up.request_nonce = [0x17; 32];

    fixture.handle.age_sessions(14 * ns::MINUTE);
    for signed in [made_up, canonical] {
        let request = head(authority, &grant.handle, &signed, &signer, 1);
        // Not the body the proof covers.
        let got = exchange(authority, &message(&request, &[0x01])).await;
        assert_eq!(got, Some(401));
    }
    // Sixteen idle minutes in all: the sweep ends the session and its
    // control connection.
    fixture.handle.age_sessions(2 * ns::MINUTE);
    fixture
        .handle
        .session_families()
        .gc_expired(UnixNanos::now().as_u64());
    assert_disconnected(&mut control.tls).await;

    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn outstanding_nonces_are_capped() {
    let fixture = boot(Settings::default()).await;
    let mut control = Control::connect(fixture.tcp).await;
    control.open_rest(&fixture.authority).await;

    let reply = control.call(&issue_rest_nonces(32)).await;
    assert!(
        matches!(&reply, DbResponse::RestNoncesIssued { nonces, .. } if nonces.len() == 32 * 32),
        "{reply:?}"
    );
    let reply = control.call(&issue_rest_nonces(1)).await;
    assert!(
        matches!(&reply, DbResponse::Error { fault } if fault.code.label() == "server_busy"),
        "{reply:?}"
    );

    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_and_stream_connections_share_the_per_ip_cap() {
    let fixture = boot(Settings {
        connections_per_ip: 3,
        ..Default::default()
    })
    .await;
    let rest_client = Client::connect(options(fixture.tcp))
        .await
        .expect("REST probe client connect");
    let rest_session = rest_client
        .open_rest_session(&fixture.authority)
        .await
        .expect("open REST session before saturation");

    let holders = [
        rest_client,
        Client::connect(options(fixture.tcp))
            .await
            .expect("second holder connect"),
        Client::connect(options(fixture.tcp))
            .await
            .expect("third holder connect"),
    ];
    let rest: SocketAddr = fixture.authority.parse().expect("socket address");
    let config = shamir_transport_tcp::tls::make_client_config_app_authenticated(
        shamir_transport_tcp::tls::AppLayerServerAuth::exporter_bound(),
    )
    .expect("client TLS config");
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
    let mut third_hello = rustls::ClientConnection::new(config, name).expect("TLS client");
    let mut hello = Vec::new();
    third_hello
        .write_tls(&mut hello)
        .expect("encode ClientHello");
    let mut third = TcpStream::connect(rest).await.expect("TCP connect");
    // Send a valid ClientHello so listener handshake expiry cannot explain a
    // quick refusal at the saturated per-IP connection cap.
    let _ = third.write_all(&hello).await;
    let mut third_byte = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(30), third.read(&mut third_byte))
        .await
        .expect("third REST connection refusal hang bound");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");

    let refused: Result<Client, ClientError> = Client::connect(options(fixture.tcp)).await;
    assert!(refused.is_err(), "the stream listener shares the cap");
    for holder in &holders {
        holder
            .ping()
            .await
            .expect("saturated slot holder remains live");
    }

    let [control, second, third_holder] = holders;
    second.close().await;
    third_holder.close().await;

    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if rest_session.ping().await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("REST becomes accessible after slots are released");
    control.close().await;
    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_closes_a_request_in_progress() {
    let fixture = boot(Settings::default()).await;
    let authority = fixture.authority.clone();
    let mut control = Control::connect(fixture.tcp).await;
    let grant = control.open_rest(&authority).await;
    let signer = control.session.signer();
    let body = wire_encode(&DbRequest::Ping).expect("encode ping");

    let mut stalled = None;
    for _ in 0..10 {
        let nonce = control.nonce().await;
        let signed = fields(&grant, &authority, nonce, &body);
        // Admitted on its head; the body never arrives.
        let mut tls = tls_connect(authority.parse().expect("socket address")).await;
        let held = head(&authority, &grant.handle, &signed, &signer, 64);
        tls.write_all(&message(&held, &[])).await.expect("send");
        tls.flush().await.expect("flush");
        // A second use of the nonce is refused only once the first holds it.
        let probe = head(&authority, &grant.handle, &signed, &signer, body.len());
        match exchange(&authority, &message(&probe, &body)).await {
            Some(401) => {
                stalled = Some(tls);
                break;
            }
            other => assert_eq!(other, Some(200), "the probe went first"),
        }
    }
    let mut stalled = stalled.expect("a request held in progress");

    let report = tokio::time::timeout(BOUND, fixture.handle.shutdown())
        .await
        .expect("shutdown finishes");
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(status(&mut stalled).await, None, "no reply after shutdown");
}

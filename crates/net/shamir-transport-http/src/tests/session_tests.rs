//! End-to-end session verification tests: real nonce store, real family
//! store, real holder signatures.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

use shamir_connect::common::credential::{HolderProof, HolderSigner};
use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::handle::{SessionHandle, SessionIdentity};
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::family::cell::AdmissionPermit;
use shamir_connect::server::family::snapshot::{NewFamily, OpenedFamily};
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::layout::{
    encode_authorization_header, encode_request_id_header, encode_rest_proof_header,
    REST_CONTENT_TYPE, REST_NONCE_TTL_NS, REST_PING_PATH, REST_REQUEST_PATH,
};
use shamir_connect::server::rest_nonce::nonce::RestNonce;
use shamir_connect::server::rest_nonce::store::{NonceClaim, RestNonceError, RestNonceStore};
use shamir_connect::server::rest_nonce::transcript::{
    build_rest_request_proof_transcript, RestRequestProofFields,
};
use shamir_connect::server::session::{Session, SessionPermissions};

use crate::config::{RestLimits, RestServerConfig};
use crate::dispatch::{
    RestConnectionGate, RestDispatcher, RestHeld, RestPendingRequest, RestRequestHead,
    RestSessionVerifier, RestVerifyError, VerifiedRestSession,
};
use crate::tests::support::{
    header, http_request, parse_response, send, send_and_read, spawn_gated_server, spawn_server,
    RecordingDispatcher, TestServer,
};

const AUTHORITY: &str = "api.example:8443";
const AUDIENCE: &str = "rest:api.example:8443";
const NOW: u64 = 900_000;
const REPLY: [u8; 7] = [0x00, 0xff, 0x81, 0x92, 0x01, 0x02, 0xfe];

/// Verifier wired to the real family + nonce stores.
struct RestTestVerifier {
    families: Arc<SessionFamilyStore>,
    nonces: Arc<RestNonceStore>,
    expected_audience: String,
    clock: Arc<AtomicU64>,
    /// Signalled after each admission.
    admitted: Arc<Notify>,
    /// Declared body lengths at or above this are refused by the ingress
    /// charge (`admit_body` answers `None` → 503 before the body is read).
    refuse_body_from: Option<usize>,
}

/// An admitted request: the family slot and the claimed nonce.
struct RestTestPending {
    families: Arc<SessionFamilyStore>,
    clock: Arc<AtomicU64>,
    head: RestRequestHead,
    permit: AdmissionPermit,
    claim: NonceClaim,
}

impl RestSessionVerifier for RestTestVerifier {
    fn admit(
        &self,
        head: RestRequestHead,
        _now_ns: u64,
    ) -> Result<Box<dyn RestPendingRequest>, RestVerifyError> {
        let now = self.clock.load(Ordering::Acquire);
        if head.audience != self.expected_audience {
            return Err(RestVerifyError::Unauthorized);
        }
        let permit = self
            .families
            .admit(&head.handle, now)
            .map_err(|_| RestVerifyError::Unauthorized)?;
        if permit.snapshot().audience != head.audience {
            return Err(RestVerifyError::Unauthorized);
        }
        let claim = self
            .nonces
            .claim(permit.snapshot(), &head.nonce, &head.audience, now)
            .map_err(|_| RestVerifyError::Unauthorized)?;
        self.admitted.notify_one();
        Ok(Box::new(RestTestPending {
            families: Arc::clone(&self.families),
            clock: Arc::clone(&self.clock),
            head,
            permit,
            claim,
        }))
    }

    fn admit_body(&self, _handle: &SessionHandle, body_len: usize) -> Option<RestHeld> {
        if self.refuse_body_from.is_some_and(|from| body_len >= from) {
            None
        } else {
            Some(Box::new(()))
        }
    }
}

impl RestPendingRequest for RestTestPending {
    fn verify(
        self: Box<Self>,
        body_sha256: [u8; 32],
        _now_ns: u64,
    ) -> Result<VerifiedRestSession, RestVerifyError> {
        let now = self.clock.load(Ordering::Acquire);
        let this = *self;
        let head = this.head;
        let snapshot = this.permit.snapshot();
        let fields = RestRequestProofFields {
            handle_digest: snapshot.handle_digest,
            generation: snapshot.generation.as_u64(),
            generation_nonce: *snapshot.generation_nonce.as_bytes(),
            request_nonce: *head.nonce.as_bytes(),
            audience: head.audience.clone(),
            authority: head.authority.clone(),
            method: head.method.clone(),
            path: head.path.clone(),
            content_type: head.content_type.clone(),
            request_id: head.request_id,
            body_sha256,
        };
        let transcript = build_rest_request_proof_transcript(&fields);
        if !snapshot.holder.verify(&transcript, &head.proof) {
            return Err(RestVerifyError::Unauthorized);
        }
        this.claim
            .consume(now)
            .map_err(|_| RestVerifyError::Unauthorized)?;
        if !this.families.is_live(&this.permit, now) {
            return Err(RestVerifyError::Unauthorized);
        }
        let session = Arc::new(Session::new(
            snapshot.user_id,
            "rest".to_owned(),
            SessionPermissions::new(false, false, Vec::new()),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0; 32],
            snapshot.created_at_ns,
        ));
        Ok(VerifiedRestSession {
            session,
            admission: this.permit,
        })
    }
}

/// Open one family backed by `holder` at `NOW`.
fn open_family(
    families: &SessionFamilyStore,
    holder: &HolderSigner,
    audience: &str,
) -> OpenedFamily {
    let new = NewFamily {
        user_id: [0x11; 16],
        credential_id: "kid-rest".to_owned(),
        credential_epoch: 1,
        audience: audience.to_owned(),
        origin: None,
        binding: SessionBindingProfile::new(
            "listener-http".to_owned(),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0x5a; 32],
        ),
        holder: holder.verifying(),
    };
    families.open_family(new, NOW).unwrap()
}

/// Server plus live session state for one family.
struct RestEnv {
    server: TestServer,
    families: Arc<SessionFamilyStore>,
    nonces: Arc<RestNonceStore>,
    clock: Arc<AtomicU64>,
    handle: SessionHandle,
    identity: SessionIdentity,
    signer: HolderSigner,
    dispatcher: Arc<RecordingDispatcher>,
    audience: String,
    authority: String,
    admitted: Arc<Notify>,
}

impl RestEnv {
    /// Boot a server over real stores for `audience`/`authority`.
    async fn start(audience: &str, authority: &str, limits: RestLimits) -> Self {
        Self::start_refusing_bodies_from(audience, authority, limits, None).await
    }

    /// Same, with the verifier's ingress charge refusing declared bodies at
    /// or above `refuse_body_from` bytes (503 before the body is read).
    async fn start_refusing_bodies_from(
        audience: &str,
        authority: &str,
        limits: RestLimits,
        refuse_body_from: Option<usize>,
    ) -> Self {
        let signer = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x41; 32]));
        let families = Arc::new(SessionFamilyStore::new());
        let nonces = Arc::new(RestNonceStore::new());
        let clock = Arc::new(AtomicU64::new(NOW));
        let opened = open_family(&families, &signer, audience);
        let config = RestServerConfig::new(AUTHORITY)
            .unwrap()
            .with_limits(limits);
        let admitted = Arc::new(Notify::new());
        let verifier = RestTestVerifier {
            families: Arc::clone(&families),
            nonces: Arc::clone(&nonces),
            expected_audience: config.audience().to_owned(),
            clock: Arc::clone(&clock),
            admitted: Arc::clone(&admitted),
            refuse_body_from,
        };
        let dispatcher = Arc::new(RecordingDispatcher::replying(REPLY.to_vec()));
        let verifier_dyn: Arc<dyn RestSessionVerifier> = Arc::new(verifier);
        let dispatcher_dyn: Arc<dyn RestDispatcher> = dispatcher.clone();
        let server = spawn_server(config, verifier_dyn, dispatcher_dyn).await;
        Self {
            server,
            families,
            nonces,
            clock,
            handle: opened.handle,
            identity: opened.internal_identity,
            signer,
            dispatcher,
            audience: audience.to_owned(),
            authority: authority.to_owned(),
            admitted,
        }
    }

    /// Issue a fresh nonce for the live family generation.
    fn issue(&self) -> RestNonce {
        self.nonces
            .issue(&self.families, &self.handle, &self.audience, NOW)
            .unwrap()
    }

    /// Stop the test server.
    async fn stop(self) {
        self.server.stop().await;
    }
}

/// Proof fields for a POST to the request endpoint on `env`.
fn base_fields(
    env: &RestEnv,
    handle: &SessionHandle,
    nonce: &RestNonce,
    request_id: u32,
    body: &[u8],
) -> RestRequestProofFields {
    let snapshot = env.families.snapshot_for_handle(handle).unwrap();
    RestRequestProofFields {
        handle_digest: snapshot.handle_digest,
        generation: snapshot.generation.as_u64(),
        generation_nonce: *snapshot.generation_nonce.as_bytes(),
        request_nonce: *nonce.as_bytes(),
        audience: env.audience.clone(),
        authority: env.authority.clone(),
        method: "POST".to_owned(),
        path: REST_REQUEST_PATH.to_owned(),
        content_type: REST_CONTENT_TYPE.to_owned(),
        request_id,
        body_sha256: sha256(body),
    }
}

/// Sign `fields` with the holder key.
fn prove(fields: &RestRequestProofFields, signer: &HolderSigner) -> HolderProof {
    signer.prove(&build_rest_request_proof_transcript(fields))
}

/// Signed framing headers for an authenticated request.
fn signed_headers(
    handle: &SessionHandle,
    nonce: &RestNonce,
    proof: &HolderProof,
    request_id: u32,
    body: &[u8],
) -> Vec<(String, String)> {
    vec![
        header("Host", AUTHORITY),
        header("Content-Type", REST_CONTENT_TYPE),
        header("Authorization", &encode_authorization_header(handle)),
        header("X-Shamir-Rest-Nonce", &nonce.to_wire_string()),
        header("X-Shamir-Proof", &encode_rest_proof_header(proof)),
        header("X-Shamir-Request-Id", &encode_request_id_header(request_id)),
        header("Content-Length", &body.len().to_string()),
    ]
}

/// Full serialized authenticated request.
fn signed_request(
    handle: &SessionHandle,
    nonce: &RestNonce,
    proof: &HolderProof,
    request_id: u32,
    body: &[u8],
) -> Vec<u8> {
    let headers = signed_headers(handle, nonce, proof, request_id, body);
    http_request("POST", REST_REQUEST_PATH, &headers, body)
}

/// A valid signed request verifies and dispatches byte for byte.
#[tokio::test]
async fn valid_signed_request_passes_numeric_bytes_byte_for_byte() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = vec![0x94, 0x00, 0x7f, 0x80, 0xff, 0xc1, 0x02];
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, REPLY.to_vec());
    assert_eq!(env.dispatcher.seen(), vec![(7, body)]);
    assert_eq!(response.header("content-type"), Some("application/msgpack"));
    env.stop().await;
}

/// A body swapped under a signed proof is rejected; the original still passes.
#[tokio::test]
async fn body_substitution_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body_a = vec![0x01, 0x02, 0x03, 0x04];
    let body_b = vec![0x01, 0x02, 0x03, 0x05];
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body_a);
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body_b);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());

    let original = signed_request(&env.handle, &nonce, &proof, 7, &body_a);
    let response = send(&env.server, &original).await;
    assert_eq!(response.status, 200);
    assert_eq!(env.dispatcher.seen().len(), 1);
    env.stop().await;
}

/// A swapped request id breaks the transcript and is rejected.
#[tokio::test]
async fn request_id_substitution_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let mut headers = signed_headers(&env.handle, &nonce, &proof, 7, &body);
    for (name, value) in &mut headers {
        if name == "X-Shamir-Request-Id" {
            *value = "8".to_owned();
        }
    }
    let raw = http_request("POST", REST_REQUEST_PATH, &headers, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// A proof bound to one nonce fails when replayed with another nonce.
#[tokio::test]
async fn nonce_substitution_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce_one = env.issue();
    let nonce_two = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce_one, 7, &body);
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce_two, &proof, 7, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// A proof signed over the ping path fails on the request endpoint.
#[tokio::test]
async fn proof_path_substitution_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let mut fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    fields.path = REST_PING_PATH.to_owned();
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// A proof signed over the wrong content type is rejected.
#[tokio::test]
async fn proof_content_type_substitution_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let mut fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    fields.content_type = "application/json".to_owned();
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// A query string on the request target is rejected as malformed.
#[tokio::test]
async fn path_with_query_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let headers = signed_headers(&env.handle, &nonce, &proof, 7, &body);
    let raw = http_request("POST", "/shamir/v1/request?x=1", &headers, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 400);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// A nonce can be consumed exactly once across sequential connections.
#[tokio::test]
async fn duplicate_nonce_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body);
    let first = send(&env.server, &raw).await;
    let second = send(&env.server, &raw).await;
    assert_eq!(first.status, 200);
    assert_eq!(second.status, 401);
    assert_eq!(env.dispatcher.seen().len(), 1);
    env.stop().await;
}

/// A nonce older than its TTL is rejected even though the family is live.
#[tokio::test]
async fn expired_nonce_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body);
    env.clock
        .store(NOW + REST_NONCE_TTL_NS + 1, Ordering::Release);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// A request bound to a different audience is rejected.
#[tokio::test]
async fn wrong_audience_rejected() {
    let env = RestEnv::start("rest:other.example", "other.example", RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// A revoked family rejects even a pre-computed valid proof.
#[tokio::test]
async fn revoked_family_rejected() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body);
    assert!(env.families.revoke_family(&env.identity));
    assert_eq!(env.nonces.cancel_family(&env.identity), 1);
    assert_eq!(env.nonces.outstanding_for_family(&env.identity), 0);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// After rotation the old handle, nonce and proof stop verifying; the new
/// handle verifies.
#[tokio::test]
async fn rotated_handle_rejects_old_nonce() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let old_nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &old_nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let rotated = env.families.rotate(&env.handle, NOW).unwrap();
    let raw = signed_request(&env.handle, &old_nonce, &proof, 7, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());

    let new_nonce = env
        .nonces
        .issue(&env.families, &rotated.handle, &env.audience, NOW)
        .unwrap();
    let new_fields = base_fields(&env, &rotated.handle, &new_nonce, 8, &body);
    let new_proof = prove(&new_fields, &env.signer);
    let raw = signed_request(&rotated.handle, &new_nonce, &new_proof, 8, &body);
    let response = send(&env.server, &raw).await;
    assert_eq!(response.status, 200);
    assert_eq!(env.dispatcher.seen().len(), 1);
    env.stop().await;
}

/// Two concurrent requests with the same nonce yield exactly one winner.
#[tokio::test]
async fn concurrent_same_nonce_has_one_winner() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = b"body".to_vec();
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let raw = signed_request(&env.handle, &nonce, &proof, 7, &body);
    let mut stream_a = env.server.connect().await;
    let mut stream_b = env.server.connect().await;
    let (raw_a, raw_b) = tokio::join!(
        send_and_read(&mut stream_a, &raw),
        send_and_read(&mut stream_b, &raw)
    );
    let status_a = parse_response(&raw_a).status;
    let status_b = parse_response(&raw_b).status;
    let mut statuses = vec![status_a, status_b];
    statuses.sort_unstable();
    assert_eq!(statuses, vec![200, 401]);
    assert_eq!(env.dispatcher.seen().len(), 1);
    env.stop().await;
}

/// At most 32 nonces are outstanding per family.
#[tokio::test]
async fn nonce_cap_is_32_per_family() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let mut issued = Vec::new();
    for _ in 0..32 {
        issued.push(env.issue());
    }
    let over = env
        .nonces
        .issue(&env.families, &env.handle, &env.audience, NOW);
    assert_eq!(over.unwrap_err(), RestNonceError::CapReached);
    assert_eq!(env.nonces.outstanding_for_family(&env.identity), 32);
    env.stop().await;
}

/// A request refused at admission is answered without waiting for its body,
/// and an outstanding nonce is what admits one.
#[tokio::test]
async fn refused_admission_answers_before_any_body_arrives() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let unknown = RestNonce::from_bytes([0x33; 32]);
    let body = vec![0xab; 1024];
    let fields = base_fields(&env, &env.handle, &unknown, 7, &body);
    let proof = prove(&fields, &env.signer);
    let headers = signed_headers(&env.handle, &unknown, &proof, 7, &body);
    // Head only: the declared body never arrives.
    let head = http_request("POST", REST_REQUEST_PATH, &headers, b"");
    let response = send(&env.server, &head).await;
    assert_eq!(response.status, 401);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// CR #2597: a valid nonce and proof are not enough — a body whose ingress
/// charge the verifier refuses is answered 503 before ANY body byte arrives
/// (the connection sends only headers), and the dispatcher sees nothing.
#[tokio::test]
async fn refused_body_charge_answers_503_before_the_body_arrives() {
    let env =
        RestEnv::start_refusing_bodies_from(AUDIENCE, AUTHORITY, RestLimits::default(), Some(1024))
            .await;
    // Valid nonce, valid proof; the DECLARED length (2 KiB) is what the
    // charge sees — the client never sends a body byte.
    let body = vec![0xab; 2048];
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let headers = signed_headers(&env.handle, &nonce, &proof, 7, &body);
    let head = http_request("POST", REST_REQUEST_PATH, &headers, b"");
    let response = send(&env.server, &head).await;
    assert_eq!(response.status, 503);
    assert!(env.dispatcher.seen().is_empty());
    env.stop().await;
}

/// Shutdown closes a connection whose body is still arriving, without a reply,
/// and the server task ends.
#[tokio::test]
async fn shutdown_closes_a_request_whose_body_is_still_arriving() {
    let env = RestEnv::start(AUDIENCE, AUTHORITY, RestLimits::default()).await;
    let body = vec![0xab; 1024];
    let nonce = env.issue();
    let fields = base_fields(&env, &env.handle, &nonce, 7, &body);
    let proof = prove(&fields, &env.signer);
    let headers = signed_headers(&env.handle, &nonce, &proof, 7, &body);
    let mut raw = http_request("POST", REST_REQUEST_PATH, &headers, b"");
    raw.extend_from_slice(&body[..16]);
    let mut stream = env.server.connect().await;
    stream.write_all(&raw).await.unwrap();
    stream.flush().await.unwrap();
    env.admitted.notified().await;
    let RestEnv {
        server, dispatcher, ..
    } = env;
    server.stop().await;
    let mut response = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("connection stayed open after shutdown");
    assert!(response.is_empty());
    assert!(dispatcher.seen().is_empty());
}

/// Gate refusing every connection.
struct ShutGate;

impl RestConnectionGate for ShutGate {
    fn admit(&self, _peer: std::net::IpAddr) -> Option<RestHeld> {
        None
    }
}

/// A connection the gate refuses is closed before any TLS byte.
#[tokio::test]
async fn refused_connection_is_closed_before_tls() {
    let families = Arc::new(SessionFamilyStore::new());
    let verifier = RestTestVerifier {
        families,
        nonces: Arc::new(RestNonceStore::new()),
        expected_audience: AUDIENCE.to_owned(),
        clock: Arc::new(AtomicU64::new(NOW)),
        admitted: Arc::new(Notify::new()),
        refuse_body_from: None,
    };
    let server = spawn_gated_server(
        RestServerConfig::new(AUTHORITY).unwrap(),
        Arc::new(verifier),
        Arc::new(RecordingDispatcher::replying(REPLY.to_vec())),
        Arc::new(ShutGate),
    )
    .await;
    let mut tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let mut response = Vec::new();
    // EOF or reset, never bytes.
    let _ = tokio::time::timeout(Duration::from_secs(5), tcp.read_to_end(&mut response))
        .await
        .expect("refused connection stayed open");
    assert!(response.is_empty());
    server.stop().await;
}

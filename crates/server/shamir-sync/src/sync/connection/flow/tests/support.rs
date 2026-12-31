//! Shared fixture for the lane-4 server-flow tests: a real
//! [`ConnectionContext`] over a temporary fjall user directory, a
//! genuine in-memory duplex [`Framer`], client-side SCRAM / key-login /
//! reconnect helpers and request-frame builders.

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

use shamir_connect::common::activation::{
    activation_transcript_hash, derive_activation_holder_key, ActivationClient,
};
use shamir_connect::common::auth_message::{AuthMessage, AuthMessageInputs};
use shamir_connect::common::credential::{
    CredentialAlgorithm, HolderProof, HolderSigner, UserPublicKey, UserSignature,
};
use shamir_connect::common::crypto::{sha256, Ed25519Keypair, StoredKey};
use shamir_connect::common::error::EnvironmentError;
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::key_login::{
    build_key_login_challenge_transcript, build_key_login_credential_proof_transcript,
    build_key_login_hello_transcript, build_key_login_receipt_transcript,
    build_key_login_session_key_transcript, verify_key_login_receipt, KeyLoginClientProofs,
    KeyLoginContext, KeyLoginHello,
};
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_connect::common::scram::{build_client_proof, DerivedKeys};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::frames::activation::{
    ActivationChallengeFrame, ActivationConfirmFrame, ActivationGrantFrame,
};
use shamir_connect::frames::key_login::{
    KeyLoginChallengeFrame, KeyLoginGrantFrame, KeyLoginHelloFrame, KeyLoginProofsFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SessionFrame, SessionGrant};
use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::config::ServerSecrets;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::lockout::InMemoryLockoutStore;
use shamir_connect::server::rate_limit::InMemoryRateLimiter;
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::session::SessionStore;
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use zeroize::Zeroizing;

use crate::connection::wire::{AuthOk, ChallengeV2, ClientProof};
use crate::connection::{handle_connection, ConnTasks, ConnectionContext, SessionSettings};
use crate::framer::{FrameReader, FrameWriter, Framer, FramerError};
use crate::meta_port::{BootstrapMeta, BootstrapTokenSnapshot, MetaError};
use crate::user_directory::FjallUserDirectory;

/// Channel-binding exporter for every fixture connection.
pub(crate) const FIXTURE_EXPORTER: [u8; 32] = [0x5a; 32];
/// Listener-pinned binding mode for every fixture connection.
pub(crate) const FIXTURE_BINDING: BindingMode = BindingMode::TlsExporter;
/// Per-user Argon2id salt of the fixture user record.
pub(crate) const FIXTURE_SALT: [u8; 16] = [0xa1; 16];
/// Password whose SCRAM derivation matches the record installed by
/// [`FixtureCores::open_with_stored_key`].
pub(crate) const FIXTURE_PASSWORD: &str = "fixture-alice-password";
/// Audience bound into every transcript by the fixture `SessionSettings`.
pub(crate) const AUDIENCE: &str = "shamir-db";
/// Canonical authority bound into key-login transcripts.
pub(crate) const AUTHORITY: &str = "shamir.test:443";
/// Fixed Ed25519 credential (user auth-key) seed.
pub(crate) const CREDENTIAL_SEED: [u8; 32] = [0x44; 32];
/// Fixed Ed25519 session-signing key seed.
pub(crate) const SESSION_SEED: [u8; 32] = [0x45; 32];

/// Fixed client nonce used by the SCRAM helper.
const SCRAM_CLIENT_NONCE: [u8; 32] = [0x53; 32];
/// Fixed client nonce used by the key-login helper.
const KEY_LOGIN_CLIENT_NONCE: [u8; 32] = [0x11; 32];

/// Watchdog applied around every awaited peer frame.
pub(crate) const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// In-memory duplex framer
// ---------------------------------------------------------------------------

/// Client-side half of the duplex: feed frames to the server, read frames
/// back, and observe terminal close.
pub(crate) struct PeerHandle {
    to_server: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
    from_server: tokio::sync::mpsc::Receiver<Vec<u8>>,
    closed: Arc<AtomicBool>,
}

impl PeerHandle {
    /// Feed one application frame to the server-side framer.
    pub(crate) async fn send_frame(&mut self, frame: Vec<u8>) {
        let sender = self
            .to_server
            .as_ref()
            .expect("peer inbound already closed");
        sender
            .send(frame)
            .await
            .expect("peer feed failed: server framer dropped");
    }

    /// Await the next server frame; `None` once the server side closed.
    pub(crate) async fn recv_frame(&mut self) -> Option<Vec<u8>> {
        self.from_server.recv().await
    }

    /// Close the client→server direction (client EOF).
    pub(crate) fn close_inbound(&mut self) {
        self.to_server.take();
    }

    /// Whether the server half has shut down its write side.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Collect every remaining server frame until the server closes.
    pub(crate) async fn drain_to_close(&mut self) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        while let Some(frame) = self.recv_frame().await {
            frames.push(frame);
        }
        frames
    }
}

/// Server-side half implementing [`Framer`] over the duplex channels.
pub(crate) struct PeerFramer {
    inbound: tokio::sync::mpsc::Receiver<Vec<u8>>,
    outbound: tokio::sync::mpsc::Sender<Vec<u8>>,
    closed: Arc<AtomicBool>,
}

/// Build a genuine in-memory duplex pair (server framer, client handle).
pub(crate) fn duplex() -> (PeerFramer, PeerHandle) {
    let (to_server, inbound) = tokio::sync::mpsc::channel(16);
    let (outbound, from_server) = tokio::sync::mpsc::channel(16);
    let closed = Arc::new(AtomicBool::new(false));
    let framer = PeerFramer {
        inbound,
        outbound,
        closed: Arc::clone(&closed),
    };
    let peer = PeerHandle {
        to_server: Some(to_server),
        from_server,
        closed,
    };
    (framer, peer)
}

impl Framer for PeerFramer {
    type Reader = PeerReader;
    type Writer = PeerWriter;

    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        match self.inbound.recv().await {
            Some(frame) => {
                if frame.len() > max {
                    return Err(FramerError::TooLarge {
                        actual: frame.len(),
                        max,
                    });
                }
                buf.extend_from_slice(&frame);
                Ok(())
            }
            None => Err(FramerError::PeerClose),
        }
    }

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        _scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        self.outbound
            .send(payload.to_vec())
            .await
            .map_err(|_| FramerError::Io("peer reader dropped".to_owned()))
    }

    async fn shutdown(&mut self) {
        self.closed.store(true, Ordering::Release);
    }

    fn split(self) -> (Self::Reader, Self::Writer) {
        (
            PeerReader {
                inbound: self.inbound,
            },
            PeerWriter {
                outbound: self.outbound,
                closed: self.closed,
            },
        )
    }
}

/// Read half of [`PeerFramer`].
pub(crate) struct PeerReader {
    inbound: tokio::sync::mpsc::Receiver<Vec<u8>>,
}

impl FrameReader for PeerReader {
    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        match self.inbound.recv().await {
            Some(frame) => {
                if frame.len() > max {
                    return Err(FramerError::TooLarge {
                        actual: frame.len(),
                        max,
                    });
                }
                buf.extend_from_slice(&frame);
                Ok(())
            }
            None => Err(FramerError::PeerClose),
        }
    }
}

/// Write half of [`PeerFramer`].
pub(crate) struct PeerWriter {
    outbound: tokio::sync::mpsc::Sender<Vec<u8>>,
    closed: Arc<AtomicBool>,
}

impl FrameWriter for PeerWriter {
    fn max_frame(&self) -> usize {
        usize::MAX
    }

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        _scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        self.outbound
            .send(payload.to_vec())
            .await
            .map_err(|_| FramerError::Io("peer reader dropped".to_owned()))
    }

    async fn shutdown(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// Audit + meta stubs
// ---------------------------------------------------------------------------

/// Read-only audit appender recording event names for state assertions.
#[derive(Default)]
pub(crate) struct RecordingAppender {
    events: Mutex<Vec<String>>,
}

impl RecordingAppender {
    /// Names of every recorded audit event, in emission order.
    pub(crate) fn event_names(&self) -> Vec<String> {
        self.events.lock().expect("audit events lock").clone()
    }
}

impl AuditAppender for RecordingAppender {
    fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error> {
        self.events
            .lock()
            .expect("audit events lock")
            .push(entry.event.clone());
        Ok(())
    }

    fn checkpoint(&self, _next_seq: u64, _prev_hmac: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

/// Bootstrap-meta stub: no outstanding bootstrap token; the real clock plus
/// a skew the test moves.
struct NoBootstrapMeta {
    skew_ns: Arc<AtomicU64>,
}

impl BootstrapMeta for NoBootstrapMeta {
    fn now_unix_nanos(&self) -> Result<u64, EnvironmentError> {
        UnixNanos::try_now().map(|now| now.as_u64() + self.skew_ns.load(Ordering::Acquire))
    }

    fn read_bootstrap_token_state(
        &self,
        _now_ns: u64,
    ) -> Result<BootstrapTokenSnapshot, MetaError> {
        Ok(BootstrapTokenSnapshot {
            active: false,
            username: None,
            expired: false,
        })
    }

    fn bootstrap_token_active(&self) -> bool {
        false
    }

    fn bootstrap_username(&self) -> Option<String> {
        None
    }

    fn bootstrap_token_path(&self) -> Option<PathBuf> {
        None
    }

    fn set_bootstrap_token(
        &self,
        _username: &str,
        _token_hash: [u8; 32],
        _expires_at_ns: u64,
        _token_path: PathBuf,
    ) -> Result<(), MetaError> {
        Ok(())
    }

    fn consume_bootstrap_token(&self) -> Result<(), MetaError> {
        Ok(())
    }

    fn rotate_bootstrap_credential_to_random<'a>(
        &self,
        _user_dir: &'a FjallUserDirectory,
        _username: &'a str,
        _kdf: KdfParams,
        _now_ns: u64,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Request-handler stub that records and echoes every request body.
pub(crate) struct EchoHandler {
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl EchoHandler {
    /// New echo handler sharing `seen` with the test.
    pub(crate) fn new(seen: Arc<Mutex<Vec<Vec<u8>>>>) -> Self {
        Self { seen }
    }
}

impl RequestHandler for EchoHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a shamir_connect::server::session::Session,
        req: &'a [u8],
        _conn: &'a shamir_connect::server::conn_services::ConnectionServices,
    ) -> HandlerFuture<'a> {
        let seen = Arc::clone(&self.seen);
        let body = req.to_vec();
        Box::pin(async move {
            seen.lock().expect("seen lock").push(body.clone());
            Ok(body)
        })
    }
}

/// Request-handler stub whose handle future never resolves; records
/// start and drop so tests can observe cancellation.
pub(crate) struct PendingHandler {
    started: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
}

impl PendingHandler {
    /// New pending handler writing into `started` / `dropped`.
    pub(crate) fn new(started: Arc<AtomicBool>, dropped: Arc<AtomicBool>) -> Self {
        Self { started, dropped }
    }
}

struct DroppedGuard(Arc<AtomicBool>);

impl Drop for DroppedGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl RequestHandler for PendingHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a shamir_connect::server::session::Session,
        _req: &'a [u8],
        _conn: &'a shamir_connect::server::conn_services::ConnectionServices,
    ) -> HandlerFuture<'a> {
        let started = Arc::clone(&self.started);
        let dropped = Arc::clone(&self.dropped);
        Box::pin(async move {
            started.store(true, Ordering::Release);
            let _guard = DroppedGuard(dropped);
            std::future::pending::<()>().await;
            Ok(Vec::new())
        })
    }
}

// ---------------------------------------------------------------------------
// Fixture cores
// ---------------------------------------------------------------------------

/// Live shared fixture state: one fjall directory per instance.
pub(crate) struct FixtureCores {
    _dir: tempfile::TempDir,
    pub(crate) user_dir: Arc<FjallUserDirectory>,
    pub(crate) user_id: [u8; 16],
    pub(crate) session_store: Arc<SessionStore>,
    pub(crate) family_store: Arc<SessionFamilyStore>,
    pub(crate) identity: Arc<ServerIdentityState>,
    pub(crate) secrets: Arc<ServerSecrets>,
    pub(crate) audit: Arc<AuditChainWriter>,
    pub(crate) appender: Arc<RecordingAppender>,
    /// Added to the server clock of connections opened from these cores.
    pub(crate) clock_skew_ns: Arc<AtomicU64>,
}

fn alice_record(stored_key: StoredKey) -> UserRecord {
    UserRecord {
        salt: FIXTURE_SALT,
        stored_key,
        server_key: Zeroizing::new([0u8; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

impl FixtureCores {
    /// Open one fjall directory and register `alice` with a dummy
    /// stored key (SCRAM logins fail; key logins still work).
    pub(crate) fn open() -> Self {
        Self::open_with_record(alice_record(StoredKey([0xc3; 32])))
    }

    /// Like [`Self::open`], but the stored key is the real SCRAM
    /// derivation of [`FIXTURE_PASSWORD`] so a valid `client_proof`
    /// can be built. Returns the derived key set.
    pub(crate) fn open_with_stored_key() -> (Self, DerivedKeys) {
        let derived = DerivedKeys::derive(
            FIXTURE_PASSWORD.as_bytes(),
            &FIXTURE_SALT,
            &KdfParams::DEFAULT,
        )
        .expect("derive fixture stored key");
        (
            Self::open_with_record(alice_record(derived.stored_key)),
            derived,
        )
    }

    fn open_with_record(record: UserRecord) -> Self {
        let dir = tempfile::TempDir::new().expect("fixture tempdir");
        let user_dir = Arc::new(
            FjallUserDirectory::open(dir.path().join("users")).expect("open fixture directory"),
        );
        let user_id = user_dir
            .insert("alice".to_owned(), record)
            .expect("insert fixture user");
        let appender = Arc::new(RecordingAppender::default());
        let audit = Arc::new(AuditChainWriter::new(
            AuditChain::new([0xbd; 32]),
            Arc::clone(&appender) as Arc<dyn AuditAppender>,
        ));
        Self {
            user_id,
            user_dir,
            session_store: Arc::new(SessionStore::new()),
            family_store: Arc::new(SessionFamilyStore::new()),
            identity: Arc::new(ServerIdentityState::from_material(&[13; 32], None, None, 0)),
            secrets: Arc::new(ServerSecrets {
                server_secret: [7; 32],
                lockout_secret: [8; 32],
            }),
            audit,
            appender,
            clock_skew_ns: Arc::new(AtomicU64::new(0)),
            _dir: dir,
        }
    }

    /// Fresh [`ConnectionContext`] with clean lockout and rate limiter.
    pub(crate) fn connection(&self, handler: Arc<dyn RequestHandler>) -> Arc<ConnectionContext> {
        let now = UnixNanos::try_now().expect("fixture clock").as_u64();
        ConnectionContext::new(
            Arc::clone(&self.identity),
            Arc::clone(&self.secrets),
            KdfParams::DEFAULT,
            Arc::clone(&self.session_store),
            Arc::clone(&self.user_dir),
            Arc::new(InMemoryLockoutStore::new()),
            Arc::new(InMemoryRateLimiter::new(now)),
            Arc::new(Argon2Semaphore::with_capacity(2)),
            Arc::clone(&self.audit),
            SessionSettings {
                family_store: Arc::clone(&self.family_store),
                audience: AUDIENCE.to_owned(),
                canonical_authorities: vec![AUTHORITY.to_owned()],
                origin: None,
                listener_profile: listener_profile_name(TransportKind::Tcp).to_owned(),
            },
            handler,
            FIXTURE_BINDING,
            TransportKind::Tcp,
            None,
            Duration::from_secs(5),
            Duration::from_secs(30),
            4,
            Arc::new(NoBootstrapMeta {
                skew_ns: Arc::clone(&self.clock_skew_ns),
            }),
            None,
            0,
            ConnTasks::new(tokio_util::sync::CancellationToken::new()),
        )
    }

    /// Spawn [`handle_connection`] over the server half of `framer`.
    pub(crate) fn spawn(
        ctx: Arc<ConnectionContext>,
        framer: impl Framer + 'static,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(handle_connection(
            ctx,
            SocketAddr::from(([127, 0, 0, 1], 0)),
            framer,
            FIXTURE_EXPORTER,
        ))
    }
}

// ---------------------------------------------------------------------------
// Client-side flow helpers
// ---------------------------------------------------------------------------

/// A post-auth client: the session grant and the matching holder signer.
pub(crate) struct ClientGrant {
    pub(crate) grant: SessionGrant,
    pub(crate) holder: HolderSigner,
}

/// The fixture SCRAM `auth_init` frame: a strict positional 4-array
/// whose first slot is the username string.
fn scram_auth_init_frame() -> Vec<u8> {
    rmp_serde::to_vec(&(
        "alice",
        serde_bytes::Bytes::new(&SCRAM_CLIENT_NONCE),
        FIXTURE_BINDING.as_u8(),
        ProtocolVersion(2).as_u8(),
    ))
    .expect("encode auth_init")
}

/// Drive the SCRAM exchange up to (and including) `auth_ok`:
/// auth_init → challenge → client_proof → auth_ok.
pub(crate) async fn scram_scram_up_to_auth_ok(
    peer: &mut PeerHandle,
    password: &[u8],
) -> (DerivedKeys, AuthMessage, AuthOk) {
    peer.send_frame(scram_auth_init_frame()).await;
    let challenge_bytes = recv_frame(peer).await;
    let challenge: ChallengeV2 = rmp_serde::from_slice(&challenge_bytes).expect("decode challenge");
    let username = NormalizedUsername::from_raw("alice").expect("normalized alice");
    let salt: [u8; 16] = challenge.salt.as_slice().try_into().expect("salt length");
    let server_nonce: [u8; 32] = challenge
        .server_nonce
        .as_slice()
        .try_into()
        .expect("server nonce length");
    let kdf = KdfParams {
        memory_kb: challenge.memory_kb,
        time: challenge.time,
        parallelism: challenge.parallelism,
        argon2_version: challenge.argon2_version,
    };
    let derived = DerivedKeys::derive(password, &salt, &kdf).expect("derive keys");
    let auth_message = AuthMessage::build(AuthMessageInputs {
        username: &username,
        client_nonce: &SCRAM_CLIENT_NONCE,
        server_nonce: &server_nonce,
        salt: &salt,
        kdf_params: kdf,
        transport_kind: TransportKind::Tcp,
        binding_mode: FIXTURE_BINDING,
        tls_exporter_or_zeros: &FIXTURE_EXPORTER,
        supported_version: ProtocolVersion(2),
    })
    .expect("build auth message");
    let proof = build_client_proof(&derived.client_key, &derived.stored_key, &auth_message);
    let proof_bytes = rmp_serde::to_vec(&ClientProof {
        client_proof: proof.to_vec(),
    })
    .expect("encode client proof");
    peer.send_frame(proof_bytes).await;
    let auth_ok_bytes = recv_frame(peer).await;
    let auth_ok: AuthOk = rmp_serde::from_slice(&auth_ok_bytes).expect("decode auth_ok");
    (derived, auth_message, auth_ok)
}

/// Full SCRAM login through the mandatory activation exchange.
pub(crate) async fn scram_login(peer: &mut PeerHandle, password: &[u8]) -> ClientGrant {
    let (derived, auth_message, auth_ok) = scram_scram_up_to_auth_ok(peer, password).await;
    let session_id: [u8; 32] = auth_ok
        .session_id
        .as_slice()
        .try_into()
        .expect("sid length");
    let session_identity = SessionIdentity::from_bytes(session_id);
    let challenge_frame =
        ActivationChallengeFrame::decode(&recv_frame(peer).await).expect("activation challenge");
    assert_eq!(
        challenge_frame.session_identity, session_identity,
        "activation challenge must carry the auth_ok session identity"
    );
    let profile = fixture_binding_profile();
    let client = ActivationClient::from_auth_message(&derived.client_key, auth_message.as_bytes())
        .expect("activation client");
    let mac = client.confirm(
        &challenge_frame.challenge.challenge,
        &session_identity,
        AUDIENCE,
        None,
        &profile,
    );
    let confirm = ActivationConfirmFrame {
        challenge: challenge_frame.challenge.challenge,
        mac,
    }
    .encode()
    .expect("encode activation confirm");
    peer.send_frame(confirm).await;
    let grant_frame =
        ActivationGrantFrame::decode(&recv_frame(peer).await).expect("activation grant");
    assert_grant_announces_query_range(&grant_frame.session);
    let holder = HolderSigner::Mac(
        derive_activation_holder_key(
            &derived.client_key,
            &activation_transcript_hash(auth_message.as_bytes()),
        )
        .expect("holder key"),
    );
    ClientGrant {
        grant: grant_frame.session,
        holder,
    }
}

/// The fixture session binding profile.
pub(crate) fn fixture_binding_profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        listener_profile_name(TransportKind::Tcp).to_owned(),
        TransportKind::Tcp,
        FIXTURE_BINDING,
        FIXTURE_EXPORTER,
    )
}

/// Enroll the Ed25519 auth key derived from `public_key` for `alice`
/// and return the issued `kid`.
pub(crate) fn enroll_key(cores: &FixtureCores, public_key: &[u8; 32]) -> String {
    cores
        .user_dir
        .enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            public_key,
            "test-label",
            "test-actor",
            1_000_000,
        )
        .expect("enroll auth key")
        .key
        .kid
}

/// Build the fixture key-login hello frame for `kid`.
pub(crate) fn key_login_hello_frame(kid: &str, session_seed: &[u8; 32], audience: &str) -> Vec<u8> {
    let session_keypair = Ed25519Keypair::from_seed(session_seed);
    let hello = KeyLoginHello {
        username: "alice".to_owned(),
        kid: kid.to_owned(),
        algorithm: CredentialAlgorithm::Ed25519,
        client_nonce: KEY_LOGIN_CLIENT_NONCE,
        audience: audience.to_owned(),
        session_signing_key: UserPublicKey::from_bytes(session_keypair.public_bytes()),
    };
    KeyLoginHelloFrame::from_hello(&hello, AUTHORITY)
        .encode()
        .expect("encode key login hello")
}

/// Build the fixture key-login hello payload used by [`key_login`].
fn key_login_hello(kid: &str, session_seed: &[u8; 32], audience: &str) -> KeyLoginHello {
    let session_keypair = Ed25519Keypair::from_seed(session_seed);
    KeyLoginHello {
        username: "alice".to_owned(),
        kid: kid.to_owned(),
        algorithm: CredentialAlgorithm::Ed25519,
        client_nonce: KEY_LOGIN_CLIENT_NONCE,
        audience: audience.to_owned(),
        session_signing_key: UserPublicKey::from_bytes(session_keypair.public_bytes()),
    }
}

/// Build the fixture proofs frame answering `challenge` for the hello
/// identified by `kid` / `audience`, signed with the given seeds.
pub(crate) fn key_login_proofs_frame(
    challenge: &KeyLoginChallengeFrame,
    kid: &str,
    session_seed: &[u8; 32],
    credential_seed: &[u8; 32],
    audience: &str,
) -> KeyLoginProofsFrame {
    let hello = key_login_hello(kid, session_seed, audience);
    let context = KeyLoginContext {
        server_identity_key: challenge.challenge.server_identity_key,
        server_identity_version: challenge.challenge.server_identity_version,
        connection_nonce: challenge.connection_nonce,
        canonical_authority: AUTHORITY.to_owned(),
        origin: None,
        binding: fixture_binding_profile(),
    };
    let hello_transcript = build_key_login_hello_transcript(&hello, &context);
    let challenge_transcript = build_key_login_challenge_transcript(
        &hello_transcript,
        &challenge.challenge.server_nonce,
        &challenge.challenge.challenge_id,
        challenge.challenge.expires_at_ns,
    );
    let credential_keypair = Ed25519Keypair::from_seed(credential_seed);
    let session_keypair = Ed25519Keypair::from_seed(session_seed);
    KeyLoginProofsFrame {
        challenge_id: challenge.challenge.challenge_id,
        proofs: KeyLoginClientProofs {
            credential_proof: UserSignature::from_bytes(credential_keypair.sign(
                &build_key_login_credential_proof_transcript(&challenge_transcript),
            )),
            session_key_proof: HolderProof::Ed25519(session_keypair.sign(
                &build_key_login_session_key_transcript(&challenge_transcript),
            )),
            server_identity_key: challenge.challenge.server_identity_key,
            challenge_transcript_hash: sha256(&challenge_transcript),
        },
    }
}

/// Full key login: hello → challenge → proofs → grant with receipt
/// verification.
pub(crate) async fn key_login(
    peer: &mut PeerHandle,
    kid: &str,
    credential_seed: [u8; 32],
    session_seed: [u8; 32],
) -> ClientGrant {
    peer.send_frame(key_login_hello_frame(kid, &session_seed, AUDIENCE))
        .await;
    let challenge_frame =
        KeyLoginChallengeFrame::decode(&recv_frame(peer).await).expect("key login challenge");
    let proofs_frame = key_login_proofs_frame(
        &challenge_frame,
        kid,
        &session_seed,
        &credential_seed,
        AUDIENCE,
    )
    .encode()
    .expect("encode key login proofs");
    peer.send_frame(proofs_frame).await;
    let grant_frame = KeyLoginGrantFrame::decode(&recv_frame(peer).await).expect("key login grant");
    assert_grant_announces_query_range(&grant_frame.session);
    let receipt_transcript = build_key_login_receipt_transcript(
        &grant_frame.challenge_transcript_hash,
        &grant_frame.session.handle,
        &grant_frame.session.internal_identity,
        grant_frame.session.generation.as_u64(),
        grant_frame.session.generation_nonce.as_bytes(),
    );
    assert!(
        verify_key_login_receipt(
            &grant_frame.server_identity_key,
            &receipt_transcript,
            &grant_frame.receipt_sig
        ),
        "key login receipt must verify"
    );
    ClientGrant {
        grant: grant_frame.session,
        holder: HolderSigner::Ed25519(Ed25519Keypair::from_seed(&session_seed)),
    }
}

/// Every session grant must announce the supported query-language range:
/// the scalar slot is the announced maximum, `server_min_query_version`
/// the announced minimum, both from `version::query_version_range`.
pub(crate) fn assert_grant_announces_query_range(grant: &SessionGrant) {
    let (min, max) = crate::version::query_version_range();
    assert_eq!(grant.server_query_version, max, "grant announces the max");
    assert_eq!(
        grant.server_min_query_version,
        Some(min),
        "grant announces the min"
    );
}

/// Sign and encode one role-4 request frame.
pub(crate) fn request_frame(
    grant: &SessionGrant,
    holder: &HolderSigner,
    sequence: u64,
    request_id: u32,
    body: &[u8],
) -> Vec<u8> {
    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: grant.handle.digest(),
        generation: grant.generation.as_u64(),
        connection_nonce: *grant.connection_nonce.as_bytes(),
        generation_nonce: *grant.generation_nonce.as_bytes(),
        sequence,
        request_id: Some(request_id),
        body: body.to_vec(),
    };
    ProofRequestFrame::sign(envelope, holder)
        .expect("sign request frame")
        .to_msgpack()
        .expect("encode request frame")
}

/// Await the next server frame with a watchdog.
pub(crate) async fn recv_frame(peer: &mut PeerHandle) -> Vec<u8> {
    tokio::time::timeout(FRAME_TIMEOUT, peer.recv_frame())
        .await
        .expect("frame timeout")
        .expect("server closed without writing a frame")
}

/// Await and decode one server session frame.
pub(crate) async fn expect_response(peer: &mut PeerHandle) -> SessionFrame {
    let bytes = recv_frame(peer).await;
    SessionFrame::decode(&bytes).expect("decode session frame")
}

/// Await the terminal close, returning any frames written before it.
pub(crate) async fn expect_close(peer: &mut PeerHandle) -> Vec<Vec<u8>> {
    tokio::time::timeout(FRAME_TIMEOUT, peer.drain_to_close())
        .await
        .expect("close timeout")
}

/// Fixed fixture timestamp (unix nanos).
pub(crate) fn now_ns() -> u64 {
    1_000_000
}

/// Run `f` on a background thread and join it — used by the concurrent
/// reconnect test so the store methods run on real OS threads.
pub(crate) fn join_two_threads<T: Send + 'static>(
    barrier: Arc<Barrier>,
    a: impl FnOnce() -> T + Send + 'static,
    b: impl FnOnce() -> T + Send + 'static,
) -> (T, T) {
    let barrier_b = Arc::clone(&barrier);
    let handle = std::thread::spawn(move || {
        barrier.wait();
        a()
    });
    let other = std::thread::spawn(move || {
        barrier_b.wait();
        b()
    });
    (
        handle.join().expect("thread a"),
        other.join().expect("thread b"),
    )
}

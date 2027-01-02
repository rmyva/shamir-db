//! Bounds of the handshake flows: the clock of an answer, the time limit of
//! every write, work kept off the async workers, the audit of a failed
//! activation, the cleanup of a refused admission and the size of `auth_ok`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_connect::common::activation::ActivationClient;
use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::TransportKind;
use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_connect::frames::activation::{ActivationChallengeFrame, ActivationConfirmFrame};
use shamir_connect::frames::key_login::{KeyLoginChallengeFrame, KeyLoginGrantFrame};
use shamir_connect::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectProofFrame, ReconnectRequestFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SessionFrame};
use shamir_connect::server::family::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript, ReconnectChallenge,
};
use shamir_connect::server::family::snapshot::{NewFamily, MAX_FAMILIES_PER_USER};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::Actor;
use zeroize::Zeroizing;

use crate::conn_limiter::ConnLimiter;
use crate::connection::handle_connection;
use crate::connection::handle_connection_with_guard;
use crate::connection::session::dict::DictionaryProvider;
use crate::framer::{Framer, FramerError};

use super::support::{
    duplex, enroll_key, expect_close, expect_response, fixture_binding_profile, key_login,
    key_login_hello_frame, key_login_proofs_frame, recv_frame, request_frame, scram_login,
    scram_scram_up_to_auth_ok, EchoHandler, FixtureCores, PeerFramer, PeerHandle, PeerReader,
    PeerWriter, AUDIENCE, CREDENTIAL_SEED, FIXTURE_BINDING, FIXTURE_EXPORTER, FIXTURE_PASSWORD,
    SESSION_SEED,
};

/// Past every 15 s challenge lifetime.
const PAST_CHALLENGE_NS: u64 = 16 * 1_000_000_000;

fn echo_context(cores: &FixtureCores) -> Arc<crate::connection::ConnectionContext> {
    cores.connection(Arc::new(EchoHandler::new(Arc::new(Mutex::new(Vec::new())))))
}

fn connect(cores: &FixtureCores) -> PeerHandle {
    let (framer, peer) = duplex();
    let _join = FixtureCores::spawn(echo_context(cores), framer);
    peer
}

fn enrolled_key(cores: &FixtureCores) -> String {
    let credential = Ed25519Keypair::from_seed(&CREDENTIAL_SEED);
    enroll_key(cores, &credential.public_bytes())
}

/// Hello → challenge, returning the valid proofs frame without sending it.
async fn key_login_up_to_proofs(peer: &mut PeerHandle, kid: &str) -> Vec<u8> {
    peer.send_frame(key_login_hello_frame(kid, &SESSION_SEED, AUDIENCE))
        .await;
    let challenge =
        KeyLoginChallengeFrame::decode(&recv_frame(peer).await).expect("key login challenge");
    key_login_proofs_frame(&challenge, kid, &SESSION_SEED, &CREDENTIAL_SEED, AUDIENCE)
        .encode()
        .expect("encode proofs")
}

/// SCRAM up to the activation challenge, returning the valid confirm frame.
async fn scram_up_to_confirm(peer: &mut PeerHandle) -> ActivationConfirmFrame {
    let (derived, auth_message, auth_ok) =
        scram_scram_up_to_auth_ok(peer, FIXTURE_PASSWORD.as_bytes()).await;
    let challenge =
        ActivationChallengeFrame::decode(&recv_frame(peer).await).expect("activation challenge");
    let identity = SessionIdentity::from_bytes(
        auth_ok
            .session_id
            .as_slice()
            .try_into()
            .expect("sid length"),
    );
    let client = ActivationClient::from_auth_message(&derived.client_key, auth_message.as_bytes())
        .expect("activation client");
    let mac = client.confirm(
        &challenge.challenge.challenge,
        &identity,
        AUDIENCE,
        None,
        &fixture_binding_profile(),
    );
    ActivationConfirmFrame {
        challenge: challenge.challenge.challenge,
        mac,
    }
}

#[tokio::test]
async fn key_login_without_a_listener_authority_is_refused() {
    let cores = FixtureCores::open();
    let kid = enrolled_key(&cores);
    let mut ctx = (*echo_context(&cores)).clone();
    ctx.session.canonical_authorities = Vec::new();
    let (framer, mut peer) = duplex();
    let _join = FixtureCores::spawn(Arc::new(ctx), framer);

    peer.send_frame(key_login_hello_frame(&kid, &SESSION_SEED, AUDIENCE))
        .await;
    assert!(
        expect_close(&mut peer).await.is_empty(),
        "no challenge without an authority"
    );
}

#[tokio::test]
async fn key_login_proofs_after_the_challenge_expired_are_refused() {
    let cores = FixtureCores::open();
    let kid = enrolled_key(&cores);
    let mut peer = connect(&cores);
    let proofs = key_login_up_to_proofs(&mut peer, &kid).await;

    cores
        .clock_skew_ns
        .store(PAST_CHALLENGE_NS, Ordering::Release);
    peer.send_frame(proofs).await;

    assert!(expect_close(&mut peer).await.is_empty(), "no grant");
    assert_eq!(cores.family_store.family_count(), 0);
}

#[tokio::test]
async fn activation_confirm_after_the_challenge_expired_is_refused() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let mut peer = connect(&cores);
    let confirm = scram_up_to_confirm(&mut peer).await;

    cores
        .clock_skew_ns
        .store(PAST_CHALLENGE_NS, Ordering::Release);
    peer.send_frame(confirm.encode().expect("encode confirm"))
        .await;

    assert!(expect_close(&mut peer).await.is_empty(), "no grant");
    assert_eq!(cores.family_store.family_count(), 0);
}

#[tokio::test]
async fn reconnect_proof_after_the_challenge_expired_is_refused() {
    let cores = FixtureCores::open();
    let kid = enrolled_key(&cores);
    let mut first = connect(&cores);
    let login = key_login(&mut first, &kid, CREDENTIAL_SEED, SESSION_SEED).await;

    let mut second = connect(&cores);
    let request = ReconnectRequestFrame {
        handle: login.grant.handle,
        client_nonce: [0x33; 32],
        audience: AUDIENCE.to_owned(),
        origin: None,
        listener_profile: listener_profile_name(TransportKind::Tcp).to_owned(),
        transport_kind: TransportKind::Tcp,
        binding_mode: FIXTURE_BINDING,
        tls_exporter_or_zeros: FIXTURE_EXPORTER,
        server_identity_version: cores.identity.current_version(),
    };
    second
        .send_frame(request.encode().expect("encode reconnect request"))
        .await;
    let frame = ReconnectChallengeFrame::decode(&recv_frame(&mut second).await)
        .expect("reconnect challenge");
    let challenge = ReconnectChallenge {
        handle_digest: frame.handle_digest,
        generation: frame.generation,
        generation_nonce: frame.generation_nonce,
        client_nonce: frame.client_nonce,
        server_nonce: frame.server_nonce,
        new_connection_nonce: frame.new_connection_nonce,
        audience: frame.audience,
        origin: frame.origin,
        binding: SessionBindingProfile::new(
            frame.listener_profile,
            frame.transport_kind,
            frame.binding_mode,
            frame.tls_exporter_or_zeros,
        ),
        server_identity_key: frame.server_identity_key,
        server_identity_version: frame.server_identity_version,
        expires_at_ns: frame.expires_at_ns,
        challenge_sig: frame.challenge_sig,
    };
    let holder = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&SESSION_SEED));
    let proof = holder.prove(&build_reconnect_proof_transcript(
        &build_reconnect_challenge_transcript(&challenge),
    ));

    cores
        .clock_skew_ns
        .store(PAST_CHALLENGE_NS, Ordering::Release);
    second
        .send_frame(
            ReconnectProofFrame { proof }
                .encode()
                .expect("encode proof"),
        )
        .await;

    assert!(expect_close(&mut second).await.is_empty(), "no grant");
    assert!(
        cores
            .family_store
            .snapshot_for_handle(&login.grant.handle)
            .is_some(),
        "the family keeps its generation"
    );
}

#[tokio::test]
async fn failed_activation_mac_is_audited() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let mut peer = connect(&cores);
    let mut confirm = scram_up_to_confirm(&mut peer).await;
    confirm.mac[0] ^= 0x01;
    peer.send_frame(confirm.encode().expect("encode confirm"))
        .await;

    assert!(expect_close(&mut peer).await.is_empty(), "no grant");
    assert_eq!(cores.appender.event_names(), ["auth_failed"]);
}

#[tokio::test]
async fn refused_admission_drops_the_rows_of_evicted_families() {
    let cores = FixtureCores::open();
    let kid = enrolled_key(&cores);
    let now = UnixNanos::try_now().expect("clock").as_u64();
    let holder = HolderSigner::Mac(Zeroizing::new([0x41; 32]));
    // A full user: idle for the family store, active for the session store.
    for index in 0..MAX_FAMILIES_PER_USER as u64 {
        let opened = cores
            .family_store
            .open_family(
                NewFamily {
                    user_id: cores.user_id,
                    credential_id: String::new(),
                    credential_epoch: 0,
                    audience: AUDIENCE.to_owned(),
                    origin: None,
                    binding: fixture_binding_profile(),
                    holder: holder.verifying(),
                },
                now - 120 * 1_000_000_000 + index,
            )
            .expect("open family");
        cores.session_store.insert(
            *opened.internal_identity.as_bytes(),
            Session::new(
                cores.user_id,
                "alice".to_owned(),
                SessionPermissions::new(false, false, Vec::new()),
                TransportKind::Tcp,
                FIXTURE_BINDING,
                FIXTURE_EXPORTER,
                now,
            ),
        );
    }

    let mut peer = connect(&cores);
    let proofs = key_login_up_to_proofs(&mut peer, &kid).await;
    peer.send_frame(proofs).await;

    assert!(expect_close(&mut peer).await.is_empty(), "no grant");
    assert_eq!(
        cores.session_store.count_for_user(&cores.user_id),
        MAX_FAMILIES_PER_USER - 1,
        "the evicted family's session row must go with it"
    );
}

/// Never finishes its `stall_at`-th write.
struct StallingFramer {
    inner: PeerFramer,
    writes: Arc<AtomicUsize>,
    stall_at: usize,
}

impl Framer for StallingFramer {
    type Reader = PeerReader;
    type Writer = PeerWriter;

    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        self.inner.read_frame_into(max, buf).await
    }

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        if self.writes.fetch_add(1, Ordering::AcqRel) + 1 == self.stall_at {
            std::future::pending::<()>().await;
        }
        self.inner.write_frame_into(payload, scratch).await
    }

    async fn shutdown(&mut self) {
        self.inner.shutdown().await;
    }

    fn split(self) -> (Self::Reader, Self::Writer) {
        self.inner.split()
    }
}

#[tokio::test(start_paused = true)]
async fn key_login_grant_write_is_bounded() {
    let cores = FixtureCores::open();
    let kid = enrolled_key(&cores);
    let (inner, mut peer) = duplex();
    let writes = Arc::new(AtomicUsize::new(0));
    // Write 1 is the challenge, write 2 the grant.
    let framer = StallingFramer {
        inner,
        writes: Arc::clone(&writes),
        stall_at: 2,
    };
    let _join = tokio::spawn(handle_connection(
        echo_context(&cores),
        SocketAddr::from(([127, 0, 0, 1], 0)),
        framer,
        FIXTURE_EXPORTER,
    ));
    let proofs = key_login_up_to_proofs(&mut peer, &kid).await;
    peer.send_frame(proofs).await;

    let frames = tokio::time::timeout(Duration::from_secs(60), peer.drain_to_close())
        .await
        .expect("the stalled grant write must be abandoned");
    assert!(frames.is_empty());
    assert_eq!(writes.load(Ordering::Acquire), 2);
}

/// The last-used stamp of a key is flushed to disk, so it runs on the
/// blocking pool: with that pool's only thread held, the grant waits.
#[test]
fn key_use_stamp_runs_off_the_async_workers() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let cores = FixtureCores::open();
        let kid = enrolled_key(&cores);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = held.recv();
        });
        let mut peer = connect(&cores);
        let proofs = key_login_up_to_proofs(&mut peer, &kid).await;
        assert_eq!(
            cores.user_dir.background_jobs().live(),
            0,
            "no key-use job before the proofs are sent"
        );
        tokio::time::pause();
        peer.send_frame(proofs).await;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while cores.user_dir.background_jobs().live() == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "key-use blocking job did not start within 30 seconds"
            );
            tokio::task::yield_now().await;
        }

        tokio::select! {
            biased;
            _ = peer.recv_frame() => panic!("unexpected grant while blocking pool is occupied"),
            _ = tokio::task::yield_now() => {}
        }
        assert!(
            !blocker.is_finished(),
            "the blocking worker must remain occupied during the check"
        );

        tokio::time::resume();
        release.send(()).expect("release the blocking thread");
        blocker.await.expect("blocker");
        KeyLoginGrantFrame::decode(&recv_frame(&mut peer).await).expect("key login grant");
    });
}

/// One repository whose dictionary is larger than a pre-auth frame.
struct LargeDictionary;

#[async_trait::async_trait]
impl DictionaryProvider for LargeDictionary {
    async fn snapshots_for(&self, _actor: &Actor, _budget: usize) -> Vec<RepoDictionarySnapshot> {
        vec![RepoDictionarySnapshot {
            database: "main".to_owned(),
            repo: "main".to_owned(),
            incarnation: [0x21; 16],
            watermark: 1_000,
            complete: true,
            entries: (1..=1_000).map(|id| (id, format!("field_{id}"))).collect(),
        }]
    }
}

/// Clients read `auth_ok` under the pre-auth frame ceiling, so a growing
/// dictionary must not travel in it; the activation grant delivers it.
#[tokio::test]
async fn large_dictionaries_travel_in_the_grant_only() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let mut ctx = echo_context(&cores);
    Arc::get_mut(&mut ctx)
        .expect("unshared context")
        .dictionary_provider = Some(Arc::new(LargeDictionary));

    let (framer, mut peer) = duplex();
    let _join = FixtureCores::spawn(Arc::clone(&ctx), framer);
    let (_, _, auth_ok) = scram_scram_up_to_auth_ok(&mut peer, FIXTURE_PASSWORD.as_bytes()).await;
    let frame = rmp_serde::to_vec(&auth_ok).expect("encode auth_ok");
    assert!(frame.len() <= MAX_PRE_AUTH_FRAME, "{} bytes", frame.len());

    let (framer, mut peer) = duplex();
    let _join = FixtureCores::spawn(ctx, framer);
    let granted = scram_login(&mut peer, FIXTURE_PASSWORD.as_bytes()).await;
    assert_eq!(granted.grant.dictionaries.len(), 1);
    assert_eq!(granted.grant.dictionaries[0].entries.len(), 1_000);
}

#[tokio::test]
async fn handle_connection_with_guard_promotes_on_login_and_releases_on_failure() {
    let limiter = ConnLimiter::new(2);
    assert_eq!(limiter.unauthenticated_cap(), 1);
    let (cores, _derived) = FixtureCores::open_with_stored_key();

    // Part 1: a failed handshake releases the unauthenticated slot.
    let guard = limiter.try_acquire_unauthenticated().expect("unauth 1");
    let (framer, peer) = duplex();
    let ctx = echo_context(&cores);
    let failed = tokio::spawn(async move {
        let mut guard = guard;
        handle_connection_with_guard(
            ctx,
            "127.0.0.1:40000".parse().unwrap(),
            framer,
            FIXTURE_EXPORTER,
            Some(&mut guard),
        )
        .await;
    });
    drop(peer);
    failed.await.expect("failed-login task joins");
    assert_eq!(limiter.active(), 0);
    assert_eq!(limiter.unauthenticated(), 0);

    // Part 2: a successful login promotes the guard off the unauthenticated
    // budget while keeping the global slot.
    let guard = limiter.try_acquire_unauthenticated().expect("unauth 2");
    let (framer, mut peer) = duplex();
    let ctx = echo_context(&cores);
    let logged_in = tokio::spawn(async move {
        let mut guard = guard;
        handle_connection_with_guard(
            ctx,
            "127.0.0.1:40001".parse().unwrap(),
            framer,
            FIXTURE_EXPORTER,
            Some(&mut guard),
        )
        .await;
    });
    let grant = scram_login(&mut peer, FIXTURE_PASSWORD.as_bytes()).await;
    // The request loop starts only after `guard.promote()` runs, so the
    // answer to one request proves the promotion already happened — no clock
    // polling.
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &[0x01]))
        .await;
    match expect_response(&mut peer).await {
        SessionFrame::Response(response) => assert_eq!(response.request_id, Some(1)),
        other => panic!("expected a response frame, got {other:?}"),
    }
    assert_eq!(limiter.unauthenticated(), 0, "guard promoted after login");
    assert_eq!(limiter.active(), 1);
    assert!(limiter.try_acquire_unauthenticated().is_some());
    logged_in.abort();
    let _ = logged_in.await;
    assert_eq!(limiter.active(), 0, "aborted task must release its slot");
    assert_eq!(limiter.unauthenticated(), 0);
}

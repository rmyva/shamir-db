//! Duplex request-loop tests: body fidelity, strict sequencing, envelope
//! binding, mid-session revocation, logout/kick and disconnect cleanup.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::envelope::RequestEnvelope;
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_connect::frames::session::SessionFrame;
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::Session;
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

use super::super::request::{row_is_still_admitted, RequestSequence};
use super::support::{
    duplex, enroll_key, expect_close, expect_response, recv_frame, request_frame, scram_login,
    EchoHandler, FixtureCores, PeerFramer, PeerHandle, CREDENTIAL_SEED,
};
use crate::byte_budget::ByteBudget;
use crate::connection::{RequestBudget, UNCHARGED_REQUEST_BYTES};
use crate::framer::{CloseIntent, Framer, FramerError, TcpFramer};
use crate::sync::connection::request_loop::WriterMsg;
use crate::sync::connection::session::writer_task::run_writer_task;
use shamir_transport_tcp::framing::write_frame;
use tokio::io::AsyncWriteExt;

/// Open a stored-key fixture, spawn a connection and complete a full
/// SCRAM login; returns the peer, the grant and the echo handler log.
async fn login_with_echo(
    cores: &FixtureCores,
) -> (
    PeerHandle,
    super::support::ClientGrant,
    Arc<Mutex<Vec<Vec<u8>>>>,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let ctx = cores.connection(Arc::new(EchoHandler::new(Arc::clone(&seen))));
    let (framer, mut peer) = duplex();
    let _join = FixtureCores::spawn(ctx, framer);
    let grant = scram_login(&mut peer, super::support::FIXTURE_PASSWORD.as_bytes()).await;
    (peer, grant, seen)
}

/// Build a correctly-signed request frame with one field overridden.
fn signed_frame_with<F>(grant: &super::support::ClientGrant, override_field: F) -> Vec<u8>
where
    F: FnOnce(AuthenticatedRequestEnvelope) -> AuthenticatedRequestEnvelope,
{
    let g = &grant.grant;
    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: g.handle.digest(),
        generation: g.generation.as_u64(),
        connection_nonce: *g.connection_nonce.as_bytes(),
        generation_nonce: *g.generation_nonce.as_bytes(),
        sequence: 0,
        request_id: Some(1),
        body: vec![0x01, 0x02],
    };
    let envelope = override_field(envelope);
    ProofRequestFrame::sign(envelope, &grant.holder)
        .expect("sign request frame")
        .to_msgpack()
        .expect("encode request frame")
}

#[tokio::test]
async fn scram_login_request_round_trip_and_body_unchanged() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    let body = vec![0xde, 0xad, 0xbe, 0xef];
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 7, &body))
        .await;
    match expect_response(&mut peer).await {
        SessionFrame::Response(response) => {
            assert_eq!(response.request_id, Some(7), "rid must be echoed");
            assert_eq!(response.res, body, "response body must be unchanged");
        }
        other => panic!("expected a response frame, got {other:?}"),
    }
    let body2 = vec![0x01, 0x02, 0x03];
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 1, 8, &body2))
        .await;
    match expect_response(&mut peer).await {
        SessionFrame::Response(response) => {
            assert_eq!(response.request_id, Some(8));
            assert_eq!(response.res, body2);
        }
        other => panic!("expected a response frame, got {other:?}"),
    }
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        2,
        "both requests must reach the handler"
    );
    assert!(
        cores
            .appender
            .event_names()
            .iter()
            .any(|event| event == "auth_success"),
        "scram login must emit an auth_success audit event"
    );
}

#[tokio::test]
async fn replay_same_signed_frame_rejected() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    let frame = request_frame(&grant.grant, &grant.holder, 0, 7, &[0xaa]);
    peer.send_frame(frame.clone()).await;
    let _ = expect_response(&mut peer).await;
    peer.send_frame(frame).await;
    let frames = expect_close(&mut peer).await;
    assert!(
        frames.is_empty(),
        "a replayed frame must be rejected closed with no further reply"
    );
    assert_eq!(seen.lock().expect("seen lock").len(), 1);
}

#[tokio::test]
async fn duplicate_sequence_different_frame_rejected() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &[0x0a]))
        .await;
    let _ = expect_response(&mut peer).await;
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 2, &[0x0b]))
        .await;
    expect_close(&mut peer).await;
    assert_eq!(seen.lock().expect("seen lock").len(), 1);
}

#[tokio::test]
async fn gap_sequence_rejected() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 1, 1, &[0x0a]))
        .await;
    expect_close(&mut peer).await;
    assert!(seen.lock().expect("seen lock").is_empty());
}

#[test]
fn wrap_exhaustion_rejected_unit() {
    let nonce = [0x51; 32];
    let mut sequence = RequestSequence::new(nonce);
    assert!(sequence.accept(&nonce, 0).is_ok(), "sequence 0 accepted");
    assert!(sequence.accept(&nonce, 0).is_err(), "replay rejected");
    assert!(sequence.accept(&nonce, 1).is_ok(), "sequence 1 accepted");
    assert!(sequence.accept(&nonce, 3).is_err(), "gap rejected");
    assert!(
        sequence.accept(&[0x52; 32], 2).is_err(),
        "wrong nonce rejected"
    );

    let mut sequence = RequestSequence::with_next(nonce, Some(u64::MAX));
    assert!(sequence.accept(&nonce, u64::MAX).is_ok(), "MAX accepted");
    assert!(sequence.accept(&nonce, 0).is_err(), "exhausted after MAX");

    let mut sequence = RequestSequence::with_next(nonce, None);
    assert!(
        sequence.accept(&nonce, 0).is_err(),
        "no next rejects everything"
    );
}

#[tokio::test]
async fn stale_generation_rejected() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    let generation = grant.grant.generation.as_u64() + 1;
    let frame = signed_frame_with(&grant, move |mut envelope| {
        envelope.generation = generation;
        envelope
    });
    peer.send_frame(frame).await;
    expect_close(&mut peer).await;
    assert!(seen.lock().expect("seen lock").is_empty());
}

#[tokio::test]
async fn wrong_connection_nonce_rejected() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    let frame = signed_frame_with(&grant, |mut envelope| {
        envelope.connection_nonce = [0x99; 32];
        envelope
    });
    peer.send_frame(frame).await;
    expect_close(&mut peer).await;
    assert!(seen.lock().expect("seen lock").is_empty());
}

#[tokio::test]
async fn wrong_holder_proof_rejected() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    let g = &grant.grant;
    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: g.handle.digest(),
        generation: g.generation.as_u64(),
        connection_nonce: *g.connection_nonce.as_bytes(),
        generation_nonce: *g.generation_nonce.as_bytes(),
        sequence: 0,
        request_id: Some(1),
        body: vec![0x01, 0x02],
    };
    let impostor = HolderSigner::Mac(Zeroizing::new([0x77; 32]));
    let frame = ProofRequestFrame::sign(envelope, &impostor)
        .expect("sign with impostor holder")
        .to_msgpack()
        .expect("encode request frame");
    peer.send_frame(frame).await;
    expect_close(&mut peer).await;
    assert!(seen.lock().expect("seen lock").is_empty());
}

#[tokio::test]
async fn sid_only_frame_rejected_post_auth() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    let sid: [u8; 32] = *grant.grant.internal_identity.as_bytes();
    let frame = RequestEnvelope::new(sid, None, vec![0xaa])
        .to_msgpack()
        .expect("encode role-0 envelope");
    peer.send_frame(frame).await;
    expect_close(&mut peer).await;
    assert!(seen.lock().expect("seen lock").is_empty());
}

#[tokio::test]
async fn key_revoked_mid_session_refused() {
    let cores = FixtureCores::open();
    let credential = Ed25519Keypair::from_seed(&CREDENTIAL_SEED);
    let kid = enroll_key(&cores, &credential.public_bytes());
    let (mut peer, grant, seen) = {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let ctx = cores.connection(Arc::new(EchoHandler::new(Arc::clone(&seen))));
        let (framer, mut peer) = duplex();
        let _join = FixtureCores::spawn(ctx, framer);
        let grant = super::support::key_login(
            &mut peer,
            &kid,
            CREDENTIAL_SEED,
            super::support::SESSION_SEED,
        )
        .await;
        (peer, grant, seen)
    };
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &[0x0a]))
        .await;
    let _ = expect_response(&mut peer).await;
    assert_eq!(seen.lock().expect("seen lock").len(), 1);

    cores
        .user_dir
        .revoke_auth_key("alice", &kid, "test-actor", 2_000_000)
        .expect("revoke auth key");

    peer.send_frame(request_frame(&grant.grant, &grant.holder, 1, 2, &[0x0b]))
        .await;
    let frame = recv_frame(&mut peer).await;
    match SessionFrame::decode(&frame).expect("decode frame") {
        SessionFrame::Error(error) => {
            assert_eq!(error.error, "session_invalidated");
        }
        other => panic!("expected an error frame, got {other:?}"),
    }
    expect_close(&mut peer).await;
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "the request after revocation must not be dispatched"
    );
    assert!(
        cores
            .family_store
            .snapshot_for_handle(&grant.grant.handle)
            .is_none(),
        "the family must be revoked"
    );
}

#[tokio::test]
async fn changed_account_epoch_refused() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let credential = Ed25519Keypair::from_seed(&[0x66; 32]);
    let _kid = enroll_key(&cores, &credential.public_bytes());
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    cores
        .user_dir
        .set_password_login_disabled("alice", true, "test-actor", 2_000_000)
        .expect("disable password login");
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &[0x0a]))
        .await;
    let frame = recv_frame(&mut peer).await;
    match SessionFrame::decode(&frame).expect("decode frame") {
        SessionFrame::Error(error) => {
            assert_eq!(error.error, "session_invalidated");
        }
        other => panic!("expected an error frame, got {other:?}"),
    }
    expect_close(&mut peer).await;
    assert!(seen.lock().expect("seen lock").is_empty());
    assert!(cores
        .family_store
        .snapshot_for_handle(&grant.grant.handle)
        .is_none());
}

#[tokio::test]
async fn disconnect_cleanup_cancels_work_and_releases_admission() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let started = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicBool::new(false));
    let ctx = cores.connection(Arc::new(super::support::PendingHandler::new(
        Arc::clone(&started),
        Arc::clone(&dropped),
    )));
    let (framer, mut peer) = duplex();
    let handle = FixtureCores::spawn(ctx, framer);
    let grant = scram_login(&mut peer, super::support::FIXTURE_PASSWORD.as_bytes()).await;

    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &[0x0a]))
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !started.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("handler must start");
    assert_eq!(
        cores
            .family_store
            .active_admissions(&grant.grant.internal_identity),
        1,
        "the in-flight request must hold one admission permit"
    );

    peer.close_inbound();
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("server task must finish within the watchdog")
        .expect("server task must not panic");
    assert!(
        dropped.load(Ordering::Acquire),
        "the pending handler future must be dropped on disconnect"
    );
    assert_eq!(
        cores
            .family_store
            .active_admissions(&grant.grant.internal_identity),
        0,
        "the admission permit must be released on disconnect"
    );
    assert_eq!(
        cores.session_store.count_for_user(&cores.user_id),
        0,
        "the legacy session row must be removed on disconnect"
    );
    assert!(peer.is_closed(), "the server must shut down its write side");
}

/// Echoes a request once the test releases it.
struct GatedHandler {
    started: Arc<AtomicBool>,
    gate: Arc<Semaphore>,
}

impl RequestHandler for GatedHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a Session,
        req: &'a [u8],
        _conn: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        let body = req.to_vec();
        Box::pin(async move {
            self.started.store(true, Ordering::Release);
            let _released = self.gate.acquire().await.map_err(|_| "closed".to_owned())?;
            Ok::<_, String>(body)
        })
    }
}

#[tokio::test]
async fn ended_family_closes_an_idle_connection() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, seen) = login_with_echo(&cores).await;
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &[0x0a]))
        .await;
    let _ = expect_response(&mut peer).await;

    assert!(cores
        .family_store
        .end_family(&grant.grant.internal_identity));

    let frames = expect_close(&mut peer).await;
    assert!(frames.is_empty(), "nothing is sent to an ended session");
    assert_eq!(seen.lock().expect("seen lock").len(), 1);
}

#[tokio::test]
async fn ended_family_answers_the_admitted_request_before_closing() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let started = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(Semaphore::new(0));
    let ctx = cores.connection(Arc::new(GatedHandler {
        started: Arc::clone(&started),
        gate: Arc::clone(&gate),
    }));
    let (framer, mut peer) = duplex();
    let _join = FixtureCores::spawn(ctx, framer);
    let grant = scram_login(&mut peer, super::support::FIXTURE_PASSWORD.as_bytes()).await;
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 9, &[0x0a]))
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !started.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("handler must start");

    assert!(cores
        .family_store
        .end_family(&grant.grant.internal_identity));
    gate.add_permits(1);

    match expect_response(&mut peer).await {
        SessionFrame::Response(response) => assert_eq!(response.request_id, Some(9)),
        other => panic!("expected the admitted request's response, got {other:?}"),
    }
    assert!(expect_close(&mut peer).await.is_empty());
}

#[tokio::test]
async fn session_row_of_an_ended_family_is_removed() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (_peer, grant, _seen) = login_with_echo(&cores).await;
    let ctx = cores.connection(Arc::new(EchoHandler::new(Arc::new(Mutex::new(Vec::new())))));
    let identity = grant.grant.internal_identity;
    let handle = grant.grant.handle;
    assert!(row_is_still_admitted(&ctx, &handle, &identity));
    assert!(cores.session_store.peek(identity.as_bytes()).is_some());

    cores.family_store.revoke_family(&identity);

    assert!(!row_is_still_admitted(&ctx, &handle, &identity));
    assert!(cores.session_store.peek(identity.as_bytes()).is_none());
}

/// Records the sessions it is told to release.
struct ReleaseHandler {
    released: Arc<Mutex<Vec<[u8; 32]>>>,
}

impl RequestHandler for ReleaseHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a Session,
        req: &'a [u8],
        _conn: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        let body = req.to_vec();
        Box::pin(async move { Ok::<_, String>(body) })
    }

    fn release_session(&self, session_id: &[u8; 32]) {
        self.released
            .lock()
            .expect("released lock")
            .push(*session_id);
    }
}

/// A revocation that committed while the login was storing its row, and that
/// found nothing to end: the recheck after the row ends it.
#[tokio::test]
async fn a_login_racing_a_revocation_leaves_nothing_behind() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (_peer, grant, _seen) = login_with_echo(&cores).await;
    let released = Arc::new(Mutex::new(Vec::new()));
    let ctx = cores.connection(Arc::new(ReleaseHandler {
        released: Arc::clone(&released),
    }));
    let identity = grant.grant.internal_identity;
    let handle = grant.grant.handle;

    assert!(row_is_still_admitted(&ctx, &handle, &identity));
    enroll_key(
        &cores,
        &Ed25519Keypair::from_seed(&[0x66; 32]).public_bytes(),
    );
    cores
        .user_dir
        .set_password_login_disabled("alice", true, "test-actor", 2_000_000)
        .expect("disable password login");

    assert!(!row_is_still_admitted(&ctx, &handle, &identity));
    assert!(cores.session_store.peek(identity.as_bytes()).is_none());
    assert!(cores.family_store.snapshot_for_handle(&handle).is_none());
    assert_eq!(
        *released.lock().expect("released lock"),
        [*identity.as_bytes()]
    );
}

/// The client of an ended session closes first: the server does not overtake
/// the answer it has just written with a close of its own.
#[tokio::test]
async fn ended_session_waits_for_its_client_to_close() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, grant, _seen) = login_with_echo(&cores).await;
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &[0x0a]))
        .await;
    let _ = expect_response(&mut peer).await;

    assert!(cores
        .family_store
        .end_family(&grant.grant.internal_identity));

    let early = tokio::time::timeout(Duration::from_millis(200), peer.recv_frame()).await;
    assert!(early.is_err(), "the server closed ahead of its client");
    peer.close_inbound();
    assert!(expect_close(&mut peer).await.is_empty());
}

/// A frame of `len` bytes in all, its length prefix included.
fn framed(len: usize) -> Vec<u8> {
    let mut frame = vec![0; len];
    let payload = u32::try_from(len - 4).expect("a test frame fits");
    frame[..4].copy_from_slice(&payload.to_be_bytes());
    frame
}

/// Frames the in-memory peer holds unread before a write parks.
const PEER_CAPACITY: usize = 16;

/// Run the writer against a peer that reads nothing until `reads_after`, with
/// one reply of `len` bytes behind a full pipe. Returns the time the writer
/// lived and the bytes of the response budget still held when it ended.
async fn write_to_a_parked_peer(len: usize, reads_after: Option<Duration>) -> (Duration, usize) {
    let (framer, mut peer) = duplex();
    let (_reader, mut writer) = framer.split();
    let budget = ByteBudget::new(Some(len));
    let push_budget = ByteBudget::unbounded();
    let (tx, mut rx) = tokio::sync::mpsc::channel(PEER_CAPACITY + 1);
    for _ in 0..PEER_CAPACITY {
        let guard = push_budget
            .try_acquire_for_session([0u8; 32], 0)
            .expect("an unbounded push budget admits a no-op guard");
        assert!(tx.try_send(WriterMsg::Push(framed(8), guard)).is_ok());
    }
    let guard = budget.acquire(len).await;
    assert!(tx
        .try_send(WriterMsg::Reply(framed(len), Some(guard)))
        .is_ok());
    let reader = tokio::spawn(async move {
        let Some(delay) = reads_after else {
            // Keep the pipe open and unread.
            return std::future::pending::<usize>().await;
        };
        tokio::time::sleep(delay).await;
        peer.drain_to_close().await.len()
    });
    let started = tokio::time::Instant::now();
    if reads_after.is_some() {
        drop(tx);
    }
    run_writer_task(
        &mut writer,
        &mut rx,
        None,
        Duration::from_secs(3600),
        Duration::from_secs(3600),
        CloseIntent::new(),
    )
    .await;
    let lived = started.elapsed();
    drop(writer);
    if reads_after.is_some() {
        let frames = reader.await.expect("the peer must not panic");
        assert_eq!(frames, PEER_CAPACITY + 1, "every frame must arrive");
    } else {
        reader.abort();
    }
    (lived, budget.used())
}

#[tokio::test(start_paused = true)]
async fn a_client_that_reads_nothing_is_dropped_and_frees_the_budget() {
    let (lived, held) = write_to_a_parked_peer(1024, None).await;
    assert_eq!(held, 0, "the reply must give its bytes back");
    assert!(lived >= Duration::from_secs(30), "closed after {lived:?}");
    assert!(lived < Duration::from_secs(35), "closed after {lived:?}");
}

#[tokio::test(start_paused = true)]
async fn a_long_reply_gets_time_in_proportion_to_its_size() {
    let (lived, held) = write_to_a_parked_peer(4 * 1024 * 1024, None).await;
    assert_eq!(held, 0);
    assert!(lived >= Duration::from_secs(60), "closed after {lived:?}");
    assert!(lived < Duration::from_secs(70), "closed after {lived:?}");
}

#[tokio::test(start_paused = true)]
async fn a_client_that_reads_late_still_gets_every_reply() {
    let (_, held) = write_to_a_parked_peer(1024, Some(Duration::from_secs(20))).await;
    assert_eq!(held, 0);
}

// #2597 — authenticated account binding of the request budget: a charged
// frame is admitted only while its ACCOUNT's share has room, even when the
// global gate has headroom.

/// Account id of the fixture login, derived from the family snapshot the
/// production `run_request_loop` stamps connections with.
fn fixture_account(cores: &FixtureCores, grant: &super::support::ClientGrant) -> [u8; 16] {
    cores
        .family_store
        .snapshot_for_handle(&grant.grant.handle)
        .expect("the login registered its family")
        .user_id
}

/// The same charged frame (body above `UNCHARGED_REQUEST_BYTES`) on a
/// connection whose account share is FREE must be admitted and echoed.
async fn charged_frame_is_admitted_and_echoed(
    cores: &FixtureCores,
    budget: &RequestBudget,
    account: [u8; 16],
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut ctx = cores.connection(Arc::new(EchoHandler::new(Arc::clone(&seen))));
    Arc::get_mut(&mut ctx)
        .expect("the context is uniquely owned before spawn")
        .request_budget = budget.clone();
    let (framer, mut peer) = duplex();
    let join = FixtureCores::spawn(ctx, framer);
    let grant = tokio::time::timeout(
        Duration::from_secs(5),
        scram_login(&mut peer, super::support::FIXTURE_PASSWORD.as_bytes()),
    )
    .await
    .expect("SCRAM login must complete within the bound");
    // The production stamp binds this connection to the SAME account.
    assert_eq!(fixture_account(cores, &grant), account);

    let body = vec![0xAA; UNCHARGED_REQUEST_BYTES + 1024];
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &body))
        .await;
    let echoed = tokio::time::timeout(Duration::from_secs(5), expect_response(&mut peer))
        .await
        .expect("the admitted charged frame must be echoed within the bound");
    match echoed {
        SessionFrame::Response(response) => {
            assert_eq!(response.request_id, Some(1));
            assert_eq!(response.res, body, "the observed payload must match");
        }
        other => panic!("expected the charged frame's echo, got {other:?}"),
    }
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "the admitted charged frame must reach the handler"
    );
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        peer.close_inbound();
        expect_close(&mut peer).await
    })
    .await
    .expect("close within the bound");
    tokio::time::timeout(Duration::from_secs(5), join)
        .await
        .expect("connection task must finish within the bound")
        .expect("connection task must not panic");
}

/// A charged frame on a connection whose account share is already spent
/// must CLOSE BEFORE DISPATCH — despite global headroom — while a small
/// uncharged body on the same connection bypasses, and an independent
/// login on a released share admits the same charged frame again.
#[tokio::test]
async fn charged_frames_bound_to_the_account_share() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    // Derive the real account from an ordinary login on a probe connection,
    // then close the probe so no detached connection stays behind.
    let (mut probe, probe_grant, _seen) = login_with_echo(&cores).await;
    let account = fixture_account(&cores, &probe_grant);
    probe.close_inbound();
    let probe_closed = tokio::time::timeout(Duration::from_secs(5), expect_close(&mut probe))
        .await
        .expect("the probe must close within the bound");
    let _ = probe_closed;

    // Test-local budget: share = `BODY + 4096` (the framer charges the
    // WHOLE signed frame, so the share must exceed the body).
    const BODY: usize = UNCHARGED_REQUEST_BYTES + 1024;
    const SHARE: usize = BODY + 4096;
    let budget = RequestBudget::new(ByteBudget::new(Some(SHARE * 16)), Duration::from_secs(30));
    // The charged frame must be charged (above the uncharged bound) and
    // must fit an EMPTY share.
    let probe_frame = request_frame(
        &probe_grant.grant,
        &probe_grant.holder,
        0,
        1,
        &vec![0xAA; BODY],
    );
    assert!(probe_frame.len() > UNCHARGED_REQUEST_BYTES);
    assert!(probe_frame.len() <= SHARE);
    // Fill the account's share from an INDEPENDENT handle of the budget;
    // keep the lease alive for the whole spent phase.
    let filler = budget
        .admit_for(account, SHARE)
        .await
        .expect("the filler must charge within the share")
        .expect("the filler is charged, not bypassed");

    // Inject the test-local budget BEFORE spawn; `run_request_loop` stamps
    // the same account from its own family snapshot.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut ctx = cores.connection(Arc::new(EchoHandler::new(Arc::clone(&seen))));
    Arc::get_mut(&mut ctx)
        .expect("the context is uniquely owned before spawn")
        .request_budget = budget.clone();
    let (framer, mut peer) = duplex();
    let join = FixtureCores::spawn(ctx, framer);
    let grant = tokio::time::timeout(
        Duration::from_secs(5),
        scram_login(&mut peer, super::support::FIXTURE_PASSWORD.as_bytes()),
    )
    .await
    .expect("SCRAM login must complete within the bound");

    // Small uncharged frame while the share is held: bypasses, echoed.
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 1, &[0x0a]))
        .await;
    let echoed = tokio::time::timeout(Duration::from_secs(5), expect_response(&mut peer))
        .await
        .expect("the small frame must be echoed within the bound");
    match echoed {
        SessionFrame::Response(response) => assert_eq!(response.request_id, Some(1)),
        other => panic!("expected the small frame's echo, got {other:?}"),
    }
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "the small uncharged frame must reach the handler"
    );

    // First charged frame: the account's share is spent, so the loop must
    // check and CLOSE before dispatch, despite global headroom.
    peer.send_frame(request_frame(
        &grant.grant,
        &grant.holder,
        1,
        2,
        &vec![0xAA; BODY],
    ))
    .await;
    let closed = tokio::time::timeout(Duration::from_secs(5), expect_close(&mut peer))
        .await
        .expect("the charged close must arrive within the bound");
    assert!(
        closed.is_empty(),
        "a share-spent charged frame closes with no reply"
    );
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "the charged frame must be refused BEFORE dispatch"
    );
    tokio::time::timeout(Duration::from_secs(5), join)
        .await
        .expect("the closed connection's task must end within the bound")
        .expect("the connection task must not panic");

    // Release the share; an INDEPENDENT login (fresh connection, injected
    // budget, empty share ledger) then admits the same charged frame.
    drop(filler);
    charged_frame_is_admitted_and_echoed(&cores, &budget, account).await;
}

/// Authenticate over channels, then read real TCP frames while replies
/// stay on the channel.
struct TcpAfterLogin(PeerFramer, TcpFramer<tokio::io::DuplexStream>);

impl Framer for TcpAfterLogin {
    type Reader = <TcpFramer<tokio::io::DuplexStream> as Framer>::Reader;
    type Writer = <PeerFramer as Framer>::Writer;

    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        self.0.read_frame_into(max, buf).await
    }

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        self.0.write_frame_into(payload, scratch).await
    }

    async fn shutdown(&mut self) {
        self.0.shutdown().await
    }

    fn split(self) -> (Self::Reader, Self::Writer) {
        (self.1.split().0, self.0.split().1)
    }
}

/// §B23 regression: `Detach::Ended` landing while a TCP frame body is
/// still being read must never re-parse the leftover bytes. The teardown
/// raw drain must accept trailing bytes until the client's EOF, and the
/// partial frame must never reach the handler.
#[tokio::test]
async fn ended_mid_frame_drains_tcp_zeros_until_client_eof() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let ctx = cores.connection(Arc::new(EchoHandler::new(Arc::clone(&seen))));
    let (framer, mut peer) = duplex();
    let (mut wire, server) = tokio::io::duplex(64);
    let handle = FixtureCores::spawn(ctx, TcpAfterLogin(framer, TcpFramer::new(server)));
    let grant = scram_login(&mut peer, super::support::FIXTURE_PASSWORD.as_bytes()).await;

    // One round trip proves the request loop is parked at its frame read.
    write_frame(
        &mut wire,
        &request_frame(&grant.grant, &grant.holder, 0, 1, &[0x0a]),
    )
    .await
    .expect("control frame write");
    match expect_response(&mut peer).await {
        SessionFrame::Response(response) => assert_eq!(response.request_id, Some(1)),
        other => panic!("expected a response frame, got {other:?}"),
    }

    // Victim frame: declares a 512-byte body but delivers only the header
    // plus 65 body bytes; the 64-byte duplex forces the server to consume
    // the header, so the read is deterministically mid-frame.
    wire.write_all(&512u32.to_be_bytes())
        .await
        .expect("header write");
    wire.write_all(&[0u8; 65])
        .await
        .expect("partial body write");

    // Fire the real `Detach::Ended` through the family store.
    assert!(cores
        .family_store
        .end_family(&grant.grant.internal_identity));

    // 200 trailing zeros exceed the duplex capacity and stay far below the
    // declared 512: only the raw drain can accept them; the old loop
    // dropped the reader and this write failed.
    wire.write_all(&[0u8; 200])
        .await
        .expect("drain must accept the trailing zeros");

    // The linger stays parked until the client's EOF.
    assert!(
        !handle.is_finished(),
        "the ended connection must linger on the raw drain, not end early"
    );
    // The client EOF is what ends the linger.
    drop(wire);
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("the ended connection's task must end within the bound")
        .expect("the connection task must not panic");
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "the partial frame must never reach the handler"
    );
}

//! Pre-auth first-frame classification tests: anything that is not a
//! SCRAM positional auth_init, a key-login hello or a reconnect request
//! is rejected closed before any flow or session-family work happens.

use std::sync::{Arc, Mutex};

use shamir_connect::common::envelope::RequestEnvelope;
use shamir_connect::frames::activation::ActivationChallengeFrame;

use super::support::{duplex, expect_close, recv_frame, EchoHandler, FixtureCores, PeerHandle};
use crate::connection::flow::first_frame::{classify_first_frame, FirstFrameKind};
use crate::connection::ConnectionContext;

/// Spawn a server connection over the fixture duplex and return the
/// client peer plus the echo-handler's seen log.
async fn spawn_with_echo(cores: &FixtureCores) -> (PeerHandle, Arc<Mutex<Vec<Vec<u8>>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let ctx: Arc<ConnectionContext> =
        cores.connection(Arc::new(EchoHandler::new(Arc::clone(&seen))));
    let (framer, peer) = duplex();
    let _join = FixtureCores::spawn(ctx, framer);
    (peer, seen)
}

async fn assert_closed_without_output(peer: &mut PeerHandle, seen: &Arc<Mutex<Vec<Vec<u8>>>>) {
    let frames = expect_close(peer).await;
    assert!(
        frames.is_empty(),
        "a rejected first frame must not produce response frames"
    );
    assert!(
        seen.lock().expect("seen lock").is_empty(),
        "a rejected first frame must never reach the handler"
    );
}

#[tokio::test]
async fn old_request_envelope_first_frame_closes_without_response() {
    let cores = FixtureCores::open();
    let (mut peer, seen) = spawn_with_echo(&cores).await;
    let frame = RequestEnvelope::new([0u8; 32], None, vec![0xaa])
        .to_msgpack()
        .expect("encode legacy request envelope");
    peer.send_frame(frame).await;
    assert_closed_without_output(&mut peer, &seen).await;
}

#[tokio::test]
async fn legacy_resume_init_frame_closes_without_response() {
    let cores = FixtureCores::open();
    let (mut peer, seen) = spawn_with_echo(&cores).await;
    let frame = rmp_serde::to_vec(&rmpv::Value::Array(vec![
        rmpv::Value::Binary(vec![0x01; 16]),
        rmpv::Value::Binary(vec![0x02; 32]),
        rmpv::Value::from(1u64),
    ]))
    .expect("encode legacy resume frame");
    peer.send_frame(frame).await;
    assert_closed_without_output(&mut peer, &seen).await;
}

#[tokio::test]
async fn named_map_auth_init_closes_without_response() {
    let cores = FixtureCores::open();
    let (mut peer, seen) = spawn_with_echo(&cores).await;
    let frame = rmp_serde::to_vec(&rmpv::Value::Map(vec![
        (
            rmpv::Value::String("user".into()),
            rmpv::Value::String("alice".into()),
        ),
        (
            rmpv::Value::String("client_nonce".into()),
            rmpv::Value::Binary(vec![0x53; 32]),
        ),
        (
            rmpv::Value::String("binding_mode".into()),
            rmpv::Value::from(2u64),
        ),
        (
            rmpv::Value::String("version".into()),
            rmpv::Value::from(2u64),
        ),
    ]))
    .expect("encode named-map auth_init");
    peer.send_frame(frame).await;
    assert_closed_without_output(&mut peer, &seen).await;
}

#[tokio::test]
async fn scram_without_activation_closes_without_dispatch() {
    let (cores, _derived) = FixtureCores::open_with_stored_key();
    let (mut peer, seen) = spawn_with_echo(&cores).await;
    let (_keys, _auth_message, auth_ok) = super::support::scram_scram_up_to_auth_ok(
        &mut peer,
        super::support::FIXTURE_PASSWORD.as_bytes(),
    )
    .await;
    let activation_challenge = ActivationChallengeFrame::decode(&recv_frame(&mut peer).await)
        .expect("activation challenge");
    assert_eq!(
        activation_challenge.session_identity.as_bytes(),
        auth_ok.session_id.as_slice(),
        "activation challenge must bind the auth_ok session id"
    );
    // Send a legacy role-0 request envelope instead of the activation
    // confirm — the server must close without ever opening a family.
    let frame = RequestEnvelope::new([0u8; 32], None, vec![0xaa])
        .to_msgpack()
        .expect("encode legacy request envelope");
    peer.send_frame(frame).await;
    let frames = expect_close(&mut peer).await;
    assert!(
        frames.is_empty(),
        "no grant or response frames may follow auth_ok without activation"
    );
    assert!(seen.lock().expect("seen lock").is_empty());
    assert_eq!(
        cores.family_store.family_count(),
        0,
        "no session family may exist without activation"
    );
    assert!(
        cores.session_store.is_empty(),
        "no legacy session may be admitted without activation"
    );
    assert!(
        !cores
            .appender
            .event_names()
            .iter()
            .any(|event| event == "auth_success"),
        "no auth_success audit event may be emitted without activation"
    );
}

#[tokio::test]
async fn unknown_first_frame_closes() {
    let cores = FixtureCores::open();
    let (mut peer, seen) = spawn_with_echo(&cores).await;
    let frame = rmp_serde::to_vec(&(9u64, 1u64)).expect("encode unknown frame");
    peer.send_frame(frame).await;
    assert_closed_without_output(&mut peer, &seen).await;
}

/// An unknown integer tag is consumed from slot 0: the string behind it must
/// not turn the frame into a password login.
#[test]
fn unknown_integer_tag_is_not_classified_as_a_password_login() {
    let frame = |slot0: rmpv::Value| {
        rmp_serde::to_vec(&rmpv::Value::Array(vec![
            slot0,
            rmpv::Value::from("alice"),
            rmpv::Value::Nil,
            rmpv::Value::Nil,
        ]))
        .expect("encode first frame")
    };
    assert!(classify_first_frame(&frame(rmpv::Value::from(99u64))).is_none());
    assert!(matches!(
        classify_first_frame(&frame(rmpv::Value::from("alice"))),
        Some(FirstFrameKind::Scram)
    ));
}

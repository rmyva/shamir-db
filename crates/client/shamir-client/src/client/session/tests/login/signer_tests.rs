//! A caller-held credential key: its error and silence reach the caller, and a
//! signature that does not verify is never sent.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{duplex, split, AsyncRead, AsyncWrite};
use tokio::net::TcpListener;

use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::key_login::KeyLoginContext;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::frames::key_login::{
    KeyLoginChallengeFrame, KeyLoginHelloFrame, KeyLoginProofsFrame,
};
use shamir_connect::frames::session::listener_profile_name;
use shamir_connect::server::key_login::KeyLoginServer;
use shamir_transport_tcp::framing::{read_frame, write_frame, FrameError};

use crate::client::transport::ChannelBinding;
use crate::client::{run_key_login, CredentialKey, KeyConnectOptions, KeyLoginRequest};
use crate::error::ClientError;
use crate::{Client, CredentialSigner, SignFuture};

const AUTHORITY: &str = "db.example.com:7331";
const CONNECTION_NONCE: [u8; 32] = [0x22; 32];
const IDENTITY_SEED: [u8; 32] = [0x31; 32];

#[derive(Clone, Copy)]
enum Answer {
    Signs,
    Fails,
    Silent,
    Garbage,
    /// Signs with another key than the one it names.
    OtherKey,
}

struct Signer(Answer);

impl CredentialSigner for Signer {
    fn public_key(&self) -> [u8; 32] {
        Ed25519Keypair::from_seed(&[0x41; 32]).public_bytes()
    }

    fn sign<'a>(&'a self, message: &'a [u8]) -> SignFuture<'a> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            match self.0 {
                Answer::Signs => Ok(Ed25519Keypair::from_seed(&[0x41; 32]).sign(message)),
                Answer::Fails => Err("the key service is down".into()),
                Answer::Silent => std::future::pending().await,
                Answer::Garbage => Ok([7; 64]),
                Answer::OtherKey => Ok(Ed25519Keypair::from_seed(&[0x42; 32]).sign(message)),
            }
        })
    }
}

fn credential(answer: Answer) -> CredentialKey {
    CredentialKey::from_signer(Arc::new(Signer(answer)))
}

fn pin() -> [u8; 32] {
    sha256(&Ed25519Keypair::from_seed(&IDENTITY_SEED).public_bytes())
}

fn now_ns() -> u64 {
    UnixNanos::try_now().expect("clock").as_u64()
}

/// Answer the hello with a challenge, then report whether proofs arrived and,
/// if they did, verify them.
async fn serve<R, W>(mut r: R, mut w: W) -> bool
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let identity = Ed25519Keypair::from_seed(&IDENTITY_SEED);
    let bytes = read_frame(&mut r, MAX_PRE_AUTH_FRAME).await.expect("hello");
    let hello = KeyLoginHelloFrame::decode(&bytes)
        .expect("decode")
        .to_hello();
    let context = KeyLoginContext {
        server_identity_key: identity.public_bytes(),
        server_identity_version: 1,
        connection_nonce: CONNECTION_NONCE,
        canonical_authority: AUTHORITY.to_owned(),
        origin: None,
        binding: SessionBindingProfile::new(
            listener_profile_name(TransportKind::Tcp).to_owned(),
            TransportKind::Tcp,
            BindingMode::None,
            [0u8; 32],
        ),
    };
    let mut state = KeyLoginServer::new();
    let now = now_ns();
    let challenge = state.begin(hello, &context, &identity, now).expect("begin");
    let bytes = KeyLoginChallengeFrame::new(CONNECTION_NONCE, challenge)
        .encode()
        .expect("encode");
    write_frame(&mut w, &bytes).await.expect("challenge");

    let bytes = match read_frame(&mut r, MAX_PRE_AUTH_FRAME).await {
        Ok(bytes) => bytes,
        Err(FrameError::PeerEof | FrameError::PeerClose) => return false,
        Err(other) => panic!("unexpected read failure: {other}"),
    };
    let proofs = KeyLoginProofsFrame::decode(&bytes).expect("proofs");
    state
        .verify(
            &proofs.challenge_id,
            &CONNECTION_NONCE,
            &CredentialKey::from_seed([0x41; 32]).public_key(),
            &proofs.proofs.credential_proof,
            &proofs.proofs.session_key_proof,
            now,
        )
        .expect("the server accepts the signer's proof");
    true
}

/// Run a key login against [`serve`]; the client side is dropped on failure so
/// the server sees the end of the stream.
async fn login(answer: Answer) -> (Option<ClientError>, bool) {
    let (client_io, server_io) = duplex(64 * 1024);
    let (server_r, server_w) = split(server_io);
    let credential = credential(answer);
    let client = async {
        let (mut r, mut w) = split(client_io);
        let request = KeyLoginRequest {
            username: "alice".to_owned(),
            kid: "kid-1".to_owned(),
            credential: &credential,
            binding: ChannelBinding::tcp_plain(),
            trusted_pin: pin(),
            canonical_authority: AUTHORITY.to_owned(),
            origin: None,
            phase: None,
        };
        // The server sends no grant: a signed login ends in a read failure.
        run_key_login(&mut r, &mut w, request).await.err()
    };
    tokio::join!(client, serve(server_r, server_w))
}

#[tokio::test]
async fn an_async_signer_signs_what_the_server_verifies() {
    let (_, proved) = login(Answer::Signs).await;
    assert!(proved);
}

#[tokio::test]
async fn a_signer_error_is_the_cause_and_nothing_is_sent() {
    let (error, proved) = login(Answer::Fails).await;
    assert!(!proved);
    let error = error.expect("refused");
    assert!(
        matches!(error, ClientError::CredentialSigner(_)),
        "{error:?}"
    );
    let source = std::error::Error::source(&error).expect("source");
    assert_eq!(source.to_string(), "the key service is down");
}

#[tokio::test]
async fn a_signature_that_does_not_verify_is_not_sent() {
    for answer in [Answer::Garbage, Answer::OtherKey] {
        let (error, proved) = login(answer).await;
        assert!(!proved);
        assert!(
            matches!(error, Some(ClientError::InvalidCredential(_))),
            "{error:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_signer_ends_at_the_handshake_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr: SocketAddr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let (r, w) = stream.into_split();
        serve(r, w).await
    });
    let budget = Duration::from_secs(2);
    let result = Client::connect_key_plain(KeyConnectOptions {
        addr,
        server_name: String::new(),
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        credential: credential(Answer::Silent),
        trusted_pin: pin(),
        canonical_authority: AUTHORITY.to_owned(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: Some(budget),
        request_timeout: None,
    })
    .await;
    let Err(error) = result else {
        panic!("a silent signer must not log in");
    };
    assert!(
        matches!(&error, ClientError::HandshakeTimeout(limit, phase)
            if *limit == budget && &**phase == "key_login"),
        "{error:?}"
    );
    assert!(!server.await.expect("server"), "no proof was sent");
}

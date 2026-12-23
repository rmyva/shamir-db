use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use shamir_collections::THasher;

use super::{
    build_prod_factory, dial_expected, LazyWireSource, Refused, ReplSource, ReplicatorCreds,
    ReplicatorPassword, UpstreamPins,
};
use crate::replication::ReplError;

const ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 20_001);

fn creds() -> ReplicatorCreds {
    ReplicatorCreds {
        user: "replicator".to_string(),
        password: ReplicatorPassword::from("unit-only"),
        server_name: "localhost".to_string(),
        pins: Arc::new(super::PinPolicy {
            configured: UpstreamPins::default(),
            learned: scc::HashMap::with_hasher(THasher::default()),
        }),
    }
}

#[test]
fn factory_dial_options_preserve_auth_pin_and_deadline_settings() {
    let source = LazyWireSource::new(format!("tcp://{ADDR}"), creds());
    let opts = LazyWireSource::dial_options(&source.creds, ADDR, None);
    assert_eq!(opts.addr, ADDR);
    assert_eq!(opts.server_name, "localhost");
    assert_eq!(opts.username, "replicator");
    assert!(opts.accept_new_host);
    assert!(opts.trusted_pin.is_none());
    assert_eq!(opts.connect_timeout, Some(Duration::from_secs(10)));
    assert_eq!(opts.handshake_timeout, None);
    assert_eq!(opts.request_timeout, Some(Duration::from_secs(35)));
}

#[test]
fn factory_dial_options_pin_a_known_key() {
    let opts = LazyWireSource::dial_options(&creds(), ADDR, Some([7; 32]));
    assert_eq!(opts.trusted_pin, Some([7; 32]));
    assert!(!opts.accept_new_host);
}

#[tokio::test]
async fn a_pull_opens_no_session() {
    let source = LazyWireSource::new(format!("tcp://{ADDR}"), creds());
    // A dial would fail as a transport error.
    let outcome = source.pull("app", "main", 1, 10, None).await;
    assert!(matches!(outcome, Err(ReplError::NoSession)), "{outcome:?}");
}

/// The dials made against a server that presents `keys` in turn.
async fn dials_against(expected: &[[u8; 32]], keys: &[u8]) -> (usize, ReplError) {
    let mut dials = 0;
    let outcome: Result<(), ReplError> = dial_expected(ADDR, expected, &mut None, |_| {
        let key = [keys[dials % keys.len()]; 32];
        dials += 1;
        assert!(dials <= 16, "the dial is unbounded");
        async move { Err(Refused::Key(key)) }
    })
    .await;
    (dials, outcome.expect_err("every dial was refused"))
}

#[tokio::test]
async fn changing_keys_cost_one_dial_for_each_expected_key_and_one_more() {
    let (dials, error) = dials_against(&[[1; 32], [2; 32]], &[2, 1]).await;
    assert_eq!(dials, 3);
    assert!(matches!(error, ReplError::Transport(_)), "{error:?}");
}

#[tokio::test]
async fn an_unexpected_key_is_dialled_once() {
    let (dials, error) = dials_against(&[[1; 32]], &[9]).await;
    assert_eq!(dials, 1);
    assert!(
        matches!(error, ReplError::UpstreamKeyMismatch { .. }),
        "{error:?}"
    );
}

/// The server counts every dial as a login: a refused one must not make the
/// next attempt begin with the key already seen to be the wrong one.
#[tokio::test]
async fn a_retry_begins_with_the_key_the_server_presented() {
    let expected = [[1; 32], [2; 32]];
    let mut presented = None;
    let mut dials = Vec::new();
    let first: Result<(), ReplError> = dial_expected(ADDR, &expected, &mut presented, |pin| {
        dials.push(pin);
        let refusal = match pin {
            Some(key) if key == [2; 32] => Refused::Other("login refused".into()),
            _ => Refused::Key([2; 32]),
        };
        async move { Err(refusal) }
    })
    .await;
    assert!(matches!(first, Err(ReplError::Transport(_))), "{first:?}");
    assert_eq!(dials, [Some([1; 32]), Some([2; 32])]);

    dials.clear();
    dial_expected(ADDR, &expected, &mut presented, |pin| {
        dials.push(pin);
        async move { Ok(()) }
    })
    .await
    .expect("the right key at once");
    assert_eq!(dials, [Some([2; 32])]);
}

#[test]
fn factory_requires_both_credentials() {
    let password = || Some(ReplicatorPassword::from("unit-only"));
    assert!(build_prod_factory(
        Some("replicator".to_string()),
        password(),
        "localhost".to_string(),
        UpstreamPins::default(),
    )
    .is_some());
    assert!(build_prod_factory(
        Some("replicator".to_string()),
        None,
        "localhost".to_string(),
        UpstreamPins::default(),
    )
    .is_none());
    assert!(build_prod_factory(
        None,
        password(),
        "localhost".to_string(),
        UpstreamPins::default(),
    )
    .is_none());
}

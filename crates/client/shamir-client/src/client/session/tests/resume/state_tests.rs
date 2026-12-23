//! The exported [`crate::ReconnectState`]: it outlives its client, is refused
//! once used or after logout, and prints nothing.

use std::sync::atomic::Ordering;

use tokio::io::duplex;

use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_transport_tcp::framing::{read_frame, FrameError};

use crate::client::transport::ChannelBinding;
use crate::client::LifecycleHooks;
use crate::error::ClientError;
use crate::Client;

fn client_over_dead_pipes() -> Client {
    let (writer, _) = duplex(64);
    let (reader, _) = duplex(64);
    Client::for_test_with_pin(reader, writer, LifecycleHooks::default(), [9; 32], 7, None)
}

#[tokio::test]
async fn exporting_leaves_the_session_to_the_state() {
    let client = client_over_dead_pipes();
    client.ends_on_close.store(true, Ordering::Release);
    let _state = client.reconnect_state();
    assert!(
        !client.ends_on_close.load(Ordering::Acquire),
        "close must not log out a session that was exported"
    );
}

#[tokio::test]
async fn the_state_is_redacted() {
    let client = client_over_dead_pipes();
    let debug = format!("{:?}", client.reconnect_state());
    assert_eq!(debug, "ReconnectState(<REDACTED>)");
}

/// The server dropped the handle of a used state: it closes on the request.
#[tokio::test]
async fn a_used_state_asks_for_primary_login() {
    let client = client_over_dead_pipes();
    let state = client.reconnect_state();
    drop(client);
    let (mut client_w, mut server_r) = duplex(4096);
    let (mut client_r, server_w) = duplex(4096);
    let server = async {
        read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("a state without its client still asks");
        drop(server_w);
    };
    let exchange = state.exchange(
        &mut client_r,
        &mut client_w,
        ChannelBinding::tcp_plain(),
        None,
    );
    let (result, ()) = tokio::join!(exchange, server);
    assert!(
        matches!(result, Err(ClientError::PrimaryLoginRequired)),
        "used state"
    );
}

#[tokio::test]
async fn a_state_is_refused_after_logout() {
    let client = client_over_dead_pipes();
    let state = client.reconnect_state();
    // The dead pipes lose the reply; the state is refused all the same.
    assert!(client.logout(false).await.is_err());

    let (mut client_w, mut server_r) = duplex(4096);
    let (mut client_r, _server_w) = duplex(4096);
    let result = state
        .exchange(
            &mut client_r,
            &mut client_w,
            ChannelBinding::tcp_plain(),
            None,
        )
        .await;
    assert!(
        matches!(result, Err(ClientError::PrimaryLoginRequired)),
        "state after logout"
    );
    drop(client_w);
    assert!(matches!(
        read_frame(&mut server_r, MAX_PRE_AUTH_FRAME).await,
        Err(FrameError::PeerEof | FrameError::PeerClose)
    ));
}

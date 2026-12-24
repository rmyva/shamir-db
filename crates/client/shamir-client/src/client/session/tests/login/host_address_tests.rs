//! Which address [`Client::connect_host`] goes on to after a failure.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use zeroize::Zeroizing;

use crate::client::session::client::Client;
use crate::client::session::options::ConnectOptions;

/// Accepts one connection and closes it without a byte.
fn hanging_up() -> (SocketAddr, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = std::thread::spawn(move || drop(listener.accept().expect("accept")));
    (addr, server)
}

fn untouched() -> (SocketAddr, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    (listener.local_addr().expect("addr"), listener)
}

async fn attempt(addrs: Vec<SocketAddr>) {
    let budget = Duration::from_secs(60);
    let opts = ConnectOptions {
        addr: addrs[0],
        server_name: "localhost".into(),
        username: "alice".into(),
        password: Zeroizing::new(b"not-the-password".to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: Some(budget),
        request_timeout: None,
    };
    let deadline = Some(tokio::time::Instant::now() + budget);
    let outcome = Client::try_addresses(addrs, opts, budget, deadline).await;
    assert!(outcome.is_err(), "no listener speaks TLS");
}

#[tokio::test]
async fn an_address_that_answered_is_the_last_one_tried() {
    let (first, server) = hanging_up();
    let (second, listener) = untouched();
    attempt(vec![first, second]).await;
    server.join().expect("first listener");
    let pending = listener.accept().map(drop);
    assert_eq!(
        pending.expect_err("the second address was dialled").kind(),
        ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn an_address_that_refuses_the_connect_is_passed_over() {
    // Bound and released: the connect is refused.
    let refused = untouched().0;
    let (second, server) = hanging_up();
    attempt(vec![refused, second]).await;
    server.join().expect("the second address was dialled");
}

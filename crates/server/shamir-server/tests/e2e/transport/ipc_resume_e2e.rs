//! Refusal tests for the retired ticket-based resume wire over the
//! local-IPC transport (Unix domain socket / Windows Named Pipe).
//!
//! The server handshake accepts only the SCRAM activation flow, the
//! key-login hello, or the reconnect request as the first frame; an
//! old-style `ResumeInit` map frame is refused before any flow work
//! starts — the server closes the connection without sending any frame
//! (no `ResumeOkWire`). Mirrors `resume_fast_path.rs`'s TLS+TCP refusal
//! tests over `unix` to prove the transport-agnostic first-frame
//! classifier rejects the retired wire here too.

use crate::common;

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::io::split;

use shamir_connect::common::types::BindingMode;

use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};

#[derive(Serialize, Deserialize)]
struct WireResumeInit {
    #[serde(with = "serde_bytes")]
    ticket: Vec<u8>,
    #[serde(with = "serde_bytes")]
    client_nonce: Vec<u8>,
    binding_mode: u8,
}

/// Server → client response for successful resume (never expected here).
#[derive(Serialize, Deserialize)]
struct WireResumeOk {
    #[serde(with = "serde_bytes")]
    session_id: Vec<u8>,
    expires_at_ns: u64,
}

#[cfg(unix)]
async fn connect_ipc(addr: &str) -> impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin {
    tokio::net::UnixStream::connect(addr)
        .await
        .expect("connect unix socket")
}

#[cfg(windows)]
async fn connect_ipc(addr: &str) -> impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin {
    tokio::net::windows::named_pipe::ClientOptions::new()
        .open(addr)
        .expect("open named pipe")
}

/// Send a legacy `ResumeInit` map frame as the first frame over IPC and
/// assert the server closes the connection without any `ResumeOkWire`.
async fn assert_legacy_resume_refused(addr: &str, ticket: Vec<u8>) {
    let stream = connect_ipc(addr).await;
    let (mut r, mut w) = split(stream);

    let mut client_nonce = [0u8; 32];
    shamir_connect::common::crypto::random_bytes(&mut client_nonce);

    let resume_init = WireResumeInit {
        ticket,
        client_nonce: client_nonce.to_vec(),
        binding_mode: BindingMode::None.as_u8(),
    };
    write_frame(&mut w, &rmp_serde::to_vec(&resume_init).unwrap())
        .await
        .expect("send legacy resume_init");

    // The server must close the connection — any read returns EOF or error.
    // Closure is the contract; no error frame is required.
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT),
    )
    .await
    .expect("should not hang");

    match result {
        Err(_) => { /* connection closed / error — expected */ }
        Ok(bytes) => {
            assert!(
                rmp_serde::from_slice::<WireResumeOk>(&bytes).is_err(),
                "must not receive a valid ResumeOkWire for a legacy resume frame"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_with_plausible_ticket_refused_over_unix_transport() {
    let temp = TempDir::new().expect("tempdir");
    let addr = common::ipc_test_addr(&temp);
    let password = b"correct horse battery staple".to_vec();
    let handle = common::spawn_ipc_with_password(&temp, &password, &addr).await;
    let server_addr = handle
        .first_ipc_path()
        .expect("the single unix listener must be bound")
        .to_string();

    // A well-formed legacy frame with 64 plausible ticket bytes.
    assert_legacy_resume_refused(&server_addr, vec![0xAB; 64]).await;

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_with_garbage_ticket_closes_connection_refused_over_unix_transport() {
    let temp = TempDir::new().expect("tempdir");
    let addr = common::ipc_test_addr(&temp);
    let password = b"correct horse battery staple 2".to_vec();
    let handle = common::spawn_ipc_with_password(&temp, &password, &addr).await;
    let server_addr = handle
        .first_ipc_path()
        .expect("the single unix listener must be bound")
        .to_string();

    // A legacy ResumeInit with a short garbage ticket.
    assert_legacy_resume_refused(
        &server_addr,
        vec![
            0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE, 0xBA, 0xBE, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
            0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
        ],
    )
    .await;

    handle.shutdown().await;
}

use crate::browser::BrowserOriginPolicy;
use crate::framing::{ws_recv, ws_send, WsFrameError};
use crate::server::{
    accept_native_ws, PreAuthLimited, MAX_PRE_AUTH_BYTES, NATIVE_WS_PATH, WS_SUBPROTOCOL,
};
use futures_util::SinkExt;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_PROTOCOL;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

const LARGE: usize = 4 * 1024 * 1024;

#[tokio::test]
async fn the_bound_is_exact_and_ends_with_the_gate() {
    let (server, mut client) = duplex(64);
    let (mut limited, gate) = PreAuthLimited::new(server, 5);
    client.write_all(b"12345678").await.unwrap();

    let mut head = [0u8; 5];
    limited.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"12345");
    assert!(limited.read_u8().await.is_err());

    gate.lift();
    let mut tail = [0u8; 3];
    limited.read_exact(&mut tail).await.unwrap();
    assert_eq!(&tail, b"678");
}

/// A message of 4 MiB to a server that waits for a login frame, then the same
/// message after the login.
#[tokio::test]
async fn a_large_message_is_read_only_after_the_login() {
    for authenticated in [false, true] {
        let (server_io, client_io) = duplex(64 * 1024);
        let (limited, gate) = PreAuthLimited::new(server_io, MAX_PRE_AUTH_BYTES);
        let server = tokio::spawn(async move {
            let mut ws = accept_native_ws(limited, NATIVE_WS_PATH, &BrowserOriginPolicy::empty())
                .await
                .expect("accept");
            assert_eq!(ws_recv(&mut ws, 4096).await.expect("login frame"), b"login");
            if authenticated {
                gate.lift();
            }
            ws_recv(&mut ws, LARGE).await.map(|frame| frame.len())
        });

        let mut request = format!("ws://localhost{NATIVE_WS_PATH}")
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(WS_SUBPROTOCOL),
        );
        let (mut client, _) = tokio_tungstenite::client_async(request, client_io)
            .await
            .expect("upgrade");
        ws_send(&mut client, b"login").await.unwrap();
        let mut message = u32::try_from(LARGE).unwrap().to_be_bytes().to_vec();
        message.resize(4 + LARGE, 7);
        // The server may close before it has read everything.
        let sent = client.send(Message::Binary(message.into())).await;

        let received = server.await.unwrap();
        if authenticated {
            sent.unwrap();
            assert_eq!(received.unwrap(), LARGE);
        } else {
            assert!(
                matches!(received, Err(WsFrameError::Io(_))),
                "read before the login: {received:?}"
            );
        }
    }
}

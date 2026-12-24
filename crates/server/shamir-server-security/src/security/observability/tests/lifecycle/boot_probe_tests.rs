use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::observability::{spawn_on_listener, BootProbe, ObservabilityState};

async fn status_line(addr: std::net::SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("send");
    let mut answer = Vec::new();
    stream
        .read_to_end(&mut answer)
        .await
        .expect("closed answer");
    let text = String::from_utf8_lossy(&answer);
    text.lines().next().unwrap_or_default().to_owned()
}

#[tokio::test]
async fn boot_probe_is_alive_but_not_ready_and_frees_its_port() {
    let probe = BootProbe::spawn("127.0.0.1:0".parse().expect("addr"))
        .await
        .expect("bind");
    let addr = probe.bound_addr();
    assert!(status_line(addr, "/healthz").await.contains("200"));
    assert!(status_line(addr, "/readyz").await.contains("503"));
    drop(probe.stop().await.expect("hand over"));
    tokio::net::TcpListener::bind(addr)
        .await
        .expect("the port is free for the server");
}

/// A request made between the probe and the server behind it is answered.
#[tokio::test]
async fn liveness_has_no_gap_between_the_probe_and_the_server() {
    let probe = BootProbe::spawn("127.0.0.1:0".parse().expect("addr"))
        .await
        .expect("bind");
    let addr = probe.bound_addr();
    let socket = probe.stop().await.expect("hand over");

    let mut early = TcpStream::connect(addr).await.expect("nothing is refused");
    early
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("send");

    let server = spawn_on_listener(&socket, ObservabilityState::new(), false, None, None, false)
        .await
        .expect("serve the handed over socket");
    let mut answer = String::new();
    early.read_to_string(&mut answer).await.expect("answer");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    drop(server);
}

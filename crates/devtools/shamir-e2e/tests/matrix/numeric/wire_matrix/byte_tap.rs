use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use shamir_connect::common::proof_envelope::ProofRequestFrame;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::DbRequest;
use shamir_query_types::wire::preflight::check_numeric_root;

use crate::common::{boot, create_db_and_items, options};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wire_matrix_public_client_post_auth_requests_are_numeric() {
    let matrix = boot().await;
    let upstream = matrix.plain;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind byte tap");
    let tap_addr = listener.local_addr().expect("tap address");
    let captures = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let captured = captures.clone();

    let forwarder = thread::spawn(move || {
        let (client, _) = listener.accept().expect("public client connects");
        let server = TcpStream::connect(upstream).expect("connect stock server");
        for stream in [&client, &server] {
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .expect("read timeout");
            stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .expect("write timeout");
        }
        let mut client_reader = client.try_clone().expect("clone client reader");
        let mut server_writer = server.try_clone().expect("clone server writer");
        let request_capture = captured.clone();
        let c2s = thread::spawn(move || loop {
            let mut prefix = [0_u8; 4];
            if client_reader.read_exact(&mut prefix).is_err() {
                break;
            }
            let length = u32::from_be_bytes(prefix) as usize;
            if length > 16 * 1024 * 1024 {
                break;
            }
            let mut frame = vec![0; length];
            if client_reader.read_exact(&mut frame).is_err() {
                break;
            }
            if let Ok(request) = ProofRequestFrame::from_msgpack(&frame) {
                let body = &request.envelope().body;
                assert_eq!(
                    check_numeric_root(body),
                    Ok(()),
                    "public dial emits numeric only"
                );
                let _: DbRequest = wire_decode(body).expect("strict numeric DB request");
                request_capture
                    .lock()
                    .expect("capture lock")
                    .push(body.to_vec());
            }
            if server_writer
                .write_all(&prefix)
                .and_then(|_| server_writer.write_all(&frame))
                .is_err()
            {
                break;
            }
        });

        let mut server_reader = server;
        let mut client_writer = client;
        let s2c = thread::spawn(move || loop {
            let mut prefix = [0_u8; 4];
            if server_reader.read_exact(&mut prefix).is_err() {
                break;
            }
            let length = u32::from_be_bytes(prefix) as usize;
            if length > 16 * 1024 * 1024 {
                break;
            }
            let mut frame = vec![0; length];
            if server_reader.read_exact(&mut frame).is_err() {
                break;
            }
            if client_writer
                .write_all(&prefix)
                .and_then(|_| client_writer.write_all(&frame))
                .is_err()
            {
                break;
            }
        });
        let _ = c2s.join();
        let _ = s2c.join();
    });

    let client = shamir_client::Client::connect_plain(options(tap_addr))
        .await
        .expect("public client connects through byte tap");
    client.ping().await.expect("numeric ping succeeds");
    create_db_and_items(&client, "a5_byte_tap").await;

    let requests = {
        let captured = captures.lock().expect("capture lock");
        captured.clone()
    };
    assert!(requests.len() >= 3, "post-auth DB requests were captured");
    for body in requests.iter() {
        assert_eq!(
            check_numeric_root(body),
            Ok(()),
            "public client request root is numeric"
        );
        let _: DbRequest = wire_decode(body).expect("numeric DB request decodes strictly");
    }
    client.close().await;
    matrix.shutdown().await;
    let _ = forwarder.join();
}

use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use shamir_query_named::server::parse;
use shamir_transport_jack::mcp_jack::auth_header::{format_request_auth, RequestAuth};
use shamir_transport_jack::mcp_jack::client::{random_nonce, sign_request, InMemorySigner, Signer};
use shamir_transport_jack::mcp_jack::encoding::encode_b64url;
use shamir_transport_jack::{
    serve_stream, JackDispatchFuture, JackDispatcher, JackEncryption, JackKey, JackKeyStore,
    JackReply, JackServerConfig, JackServerEvent, JackServerObserver,
};
use tokio::io::{split, AsyncReadExt, AsyncWriteExt};
use tokio::runtime::Builder;
use tokio::time::timeout;

const AUDIENCE: &str = "https://jack.test/mcp";

/// Longer than any deadline a finished input can leave open.
const PATIENCE: Duration = Duration::from_secs(30);

/// One connection of the listener over a pipe. The first byte, modulo 3, says
/// what the rest is: 0 all the bytes of the connection, 1 the body of a validly
/// signed request, 2 what follows a `Jack-Auth` line with a false signature.
/// No panic, the connection ends and is reported once, and only a signed
/// request is dispatched.
pub fn check(data: &[u8]) -> bool {
    let Some((&mode, rest)) = data.split_first() else {
        return false;
    };
    let signer = InMemorySigner::from_seed(&[51; 32]).expect("a seed of 32 bytes");
    let signed = mode % 3 == 1;
    let request = match mode % 3 {
        0 => rest.to_vec(),
        1 => signed_request(&signer, rest),
        _ => unproven_request(&signer, rest),
    };

    let events = Arc::new(AtomicUsize::new(0));
    let dispatched = Arc::new(AtomicUsize::new(0));
    let config = JackServerConfig::new(
        "127.0.0.1:0".parse().expect("an address"),
        AUDIENCE,
        JackEncryption::Optional,
    )
    .expect("a loopback config")
    .with_observer(Arc::new(Events(Arc::clone(&events))));
    let keys = Arc::new(OneKey {
        kid: signer.kid().to_owned(),
        public_key: signer.public_key(),
    });
    let dispatcher = Arc::new(Counting(Arc::clone(&dispatched)));

    let runtime = Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime");
    let reply = runtime.block_on(async {
        let (client, server) = tokio::io::duplex(1 << 20);
        let served = serve_stream(server, &config, keys, dispatcher, [93; 32]);
        let exchanged = async {
            let (mut reader, mut writer) = split(client);
            let write = async {
                // The listener may end before it has taken all of it.
                let _ = writer.write_all(&request).await;
                let _ = writer.shutdown().await;
            };
            let read = async {
                let mut reply = Vec::new();
                let _ = reader.read_to_end(&mut reply).await;
                reply
            };
            tokio::join!(write, read).1
        };
        let (served, reply) = timeout(PATIENCE, async { tokio::join!(served, exchanged) })
            .await
            .expect("the connection ends");
        served.expect("the listener is built");
        reply
    });

    let dispatched = dispatched.load(Ordering::Relaxed);
    assert_eq!(
        events.load(Ordering::Relaxed),
        1,
        "one event per connection"
    );
    assert!(
        reply.is_empty() || reply.starts_with(b"HTTP/1."),
        "no status line"
    );
    // The first digit of the status.
    let success = reply.get(9) == Some(&b'2');
    if signed {
        assert!(
            reply.starts_with(b"HTTP/1.1 "),
            "a signed request is answered"
        );
        assert!(dispatched <= 1);
        assert!(dispatched == 0 || success, "a dispatched request succeeds");
        success
    } else {
        assert_eq!(dispatched, 0, "dispatched without a signature");
        assert!(!success, "success without a signature");
        !reply.is_empty()
    }
}

fn unix_seconds() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock after 1970");
    i64::try_from(elapsed.as_secs()).expect("seconds in i64")
}

fn signed_request(signer: &InMemorySigner, body: &[u8]) -> Vec<u8> {
    let nonce = random_nonce().expect("random bytes");
    let signed = sign_request(
        signer,
        AUDIENCE,
        "POST",
        "/mcp",
        body,
        &nonce,
        unix_seconds(),
    )
    .expect("a request is signed");
    let mut request = format!(
        "POST /mcp HTTP/1.1\r\nHost: localhost\r\nJack-Auth: {}\r\nContent-Length: {}\r\n\r\n",
        signed.header_value,
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    request
}

fn unproven_request(signer: &InMemorySigner, rest: &[u8]) -> Vec<u8> {
    let auth = format_request_auth(&RequestAuth {
        kid: signer.kid().to_owned(),
        ts: unix_seconds(),
        nonce: encode_b64url(&[5; 16]),
        sig: encode_b64url(&[3; 64]),
    });
    let mut request =
        format!("POST /mcp HTTP/1.1\r\nHost: localhost\r\nJack-Auth: {auth}\r\n").into_bytes();
    request.extend_from_slice(rest);
    request
}

struct OneKey {
    kid: String,
    public_key: [u8; 32],
}

impl JackKeyStore for OneKey {
    fn lookup(&self, key_id: &str) -> Option<JackKey> {
        (key_id == self.kid).then(|| JackKey {
            key_id: self.kid.clone(),
            public_key: self.public_key,
            user_name: "alice".to_owned(),
        })
    }
}

struct Events(Arc<AtomicUsize>);

impl JackServerObserver for Events {
    fn on_event(&self, _: JackServerEvent) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// Counts the calls and reads their arguments as the server does.
struct Counting(Arc<AtomicUsize>);

impl JackDispatcher for Counting {
    fn dispatch<'a>(
        &'a self,
        _: &'a str,
        _: IpAddr,
        arguments: &'a [u8],
    ) -> JackDispatchFuture<'a> {
        Box::pin(async move {
            assert_eq!(arguments.first(), Some(&b'{'), "arguments are no object");
            let _ = parse(arguments);
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(JackReply {
                json: b"{}".to_vec(),
                receipt: None,
            })
        })
    }
}

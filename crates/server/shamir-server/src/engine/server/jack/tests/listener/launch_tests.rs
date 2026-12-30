//! The listener as a server starts it: absent, refused, running.

use std::future::Future;
use std::net::TcpListener;

use crate::config::Config;
use crate::db_handler::NodeMode;
use crate::server::boot_error::BootError;
use crate::server::{BootstrapMode, ServerHandle, ServerLauncher};
use crate::server_meta::ServerMetaStore;
use crate::user_directory::FjallUserDirectory;

use super::super::support::{enroll_key, insert_user, jack_config, seed_of, JackClient, AUDIENCE};

/// The futures of a server start need a roomy stack in a test build.
fn on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(body())
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

async fn launch(config: Config) -> Result<ServerHandle, BootError> {
    ServerLauncher {
        config,
        bootstrap: BootstrapMode::Skip,
        node_mode: NodeMode::ReadWrite,
    }
    .launch()
    .await
}

async fn stop(handle: ServerHandle) {
    let report = handle.shutdown().await;
    assert!(report.is_clean(), "{report:?}");
}

/// A server without the listener has no port and no key of it. The same data
/// directory then serves a key that was enrolled before.
#[test]
fn a_disabled_listener_leaves_no_trace_and_can_be_enabled_later() {
    on_big_stack(|| async {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = jack_config(dir.path());
        config.security.jack_listener.enabled = false;
        let handle = launch(config.clone()).await.expect("start without it");
        assert_eq!(handle.jack_addr, None);
        assert_eq!(handle.listener_tasks.len(), 1);
        stop(handle).await;

        // Read as the command `jack-public-key` does, before the first start.
        let answer_key = {
            let meta = ServerMetaStore::open_or_init(dir.path().join("server_meta"));
            let meta = meta.expect("server meta");
            assert!(!meta.has_jack_answer_seed().expect("answer seed"));
            meta.jack_answer_key().expect("answer key").public_bytes()
        };
        {
            let users = FjallUserDirectory::open(dir.path().join("users")).expect("directory");
            insert_user(&users, "root", true);
            enroll_key(&users, "root", seed_of("root"));
        }

        config.security.jack_listener.enabled = true;
        let handle = launch(config).await.expect("start with it");
        let addr = handle.jack_addr.expect("its address");
        assert_eq!(handle.listener_tasks.len(), 2);
        let root = JackClient::new(addr, AUDIENCE, seed_of("root"), answer_key).await;
        let reply = root
            .ask(
                r#"{
                    "op": "execute",
                    "query_version": 5,
                    "db": "default",
                    "batch": {
                        "id": 1,
                        "queries": {"dbs": {"list": "databases"}}
                    }
                }"#,
            )
            .await;
        assert_eq!(reply["kind"], "batch", "{reply}");
        stop(handle).await;
        assert!(root.try_ask(r#"{"op": "ping"}"#).await.is_err());
    });
}

/// The operator asked for the listener, so a server without it is no success.
#[test]
fn a_server_that_cannot_bind_the_listener_does_not_start() {
    on_big_stack(|| async {
        let dir = tempfile::tempdir().expect("tempdir");
        let taken = TcpListener::bind("127.0.0.1:0").expect("a port");
        let mut config = jack_config(dir.path());
        config.security.jack_listener.addr = taken.local_addr().expect("address").to_string();
        match launch(config).await.err() {
            Some(BootError::Bind(message)) => assert!(message.contains("jack"), "{message}"),
            other => panic!("the start did not fail as it should: {other:?}"),
        }
    });
}

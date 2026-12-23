//! A server with a never-safe browser Origin in its allow list does not start.

use tempfile::TempDir;

use shamir_server::config::{ListenerConfig, ListenerKind, ProfileKind};
use shamir_server::server::ServerLauncher;

use super::support::{config, with_password};

fn launcher(temp: &TempDir, origin: &str) -> ServerLauncher {
    let mut config = config(temp);
    config.listeners = vec![ListenerConfig {
        kind: ListenerKind::Ws,
        addr: "127.0.0.1:0".into(),
        profile: Some(ProfileKind::TlsNoExport),
        path: Some("/shamir/v1/browser".into()),
        kdf_override: None,
        browser_origin_allowlist: vec![origin.to_owned()],
        authority: None,
    }];
    ServerLauncher {
        node_mode: Default::default(),
        config,
        bootstrap: with_password("admin", "correct horse battery staple")(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_never_safe_origin_stops_the_start() {
    for origin in ["http://app.example.com", "https://*.com"] {
        let temp = TempDir::new().expect("tempdir");
        let error = match launcher(&temp, origin).launch().await {
            Ok(_) => panic!("{origin} must be refused"),
            Err(error) => format!("{error:?}"),
        };
        assert!(error.contains("unsafe origin pattern"), "{error}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_loopback_http_origin_still_starts() {
    let temp = TempDir::new().expect("tempdir");
    launcher(&temp, "http://localhost:3000")
        .launch()
        .await
        .expect("loopback http is accepted with a warning")
        .shutdown()
        .await;
}

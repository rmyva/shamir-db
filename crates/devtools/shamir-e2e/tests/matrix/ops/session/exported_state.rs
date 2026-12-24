//! An exported reconnect state on every transport: it resumes after its client
//! disconnected, once per generation, and not after logout.

use std::time::Duration;

use zeroize::Zeroizing;

use shamir_client::{
    Client, ClientError, ConnectLocalOptions, ReconnectLocalOptions, ReconnectState,
};

use crate::common::{
    boot, browser_session_options, options, reconnect_options, Matrix, PASSWORD, USERNAME,
};

#[derive(Clone, Copy, Debug)]
enum Transport {
    Tls,
    Ws,
    Plain,
    Ipc,
    Browser,
}

async fn connect(matrix: &Matrix, transport: Transport) -> Client {
    match transport {
        Transport::Tls => Client::connect(options(matrix.tcp)).await,
        Transport::Ws => Client::connect_ws(options(matrix.ws)).await,
        Transport::Plain => Client::connect_plain(options(matrix.plain)).await,
        Transport::Ipc => {
            Client::connect_local({
                let mut new_options = ConnectLocalOptions::new(
                    matrix.ipc.clone(),
                    USERNAME.into(),
                    Zeroizing::new(PASSWORD.to_vec()),
                );
                new_options.accept_new_host = true;
                new_options.connect_timeout = Some(Duration::from_secs(10));
                new_options.handshake_timeout = Some(Duration::from_secs(60));
                new_options.request_timeout = Some(Duration::from_secs(30));
                new_options
            })
            .await
        }
        Transport::Browser => Client::connect_ws_browser(browser_session_options(matrix)).await,
    }
    .expect("login")
}

async fn resume(
    matrix: &Matrix,
    transport: Transport,
    state: &ReconnectState,
) -> Result<Client, ClientError> {
    match transport {
        Transport::Tls => state.reconnect(reconnect_options(matrix.tcp)).await,
        Transport::Ws => state.reconnect_ws(reconnect_options(matrix.ws)).await,
        Transport::Plain => state.reconnect_plain(reconnect_options(matrix.plain)).await,
        Transport::Ipc => {
            state
                .reconnect_local({
                    let mut new_options = ReconnectLocalOptions::new(matrix.ipc.clone());
                    new_options.connect_timeout = Some(Duration::from_secs(10));
                    new_options.handshake_timeout = Some(Duration::from_secs(60));
                    new_options.request_timeout = Some(Duration::from_secs(30));
                    new_options
                })
                .await
        }
        Transport::Browser => {
            state
                .reconnect_ws_browser(reconnect_options(matrix.ws_browser), matrix.browser_trust())
                .await
        }
    }
}

fn assert_refused(result: Result<Client, ClientError>, why: &str) {
    match result {
        Ok(_) => panic!("{why}: resumed"),
        // A server that closes without a TLS goodbye reads as a transport error.
        Err(ClientError::PrimaryLoginRequired | ClientError::Transport { .. }) => {}
        Err(other) => panic!("{why}: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exported_state_resumes_once_and_not_after_logout() {
    let matrix = boot().await;
    for transport in [
        Transport::Tls,
        Transport::Ws,
        Transport::Plain,
        Transport::Ipc,
        Transport::Browser,
    ] {
        let client = connect(&matrix, transport).await;
        let state = client.reconnect_state();
        client.disconnect().await;

        let next = resume(&matrix, transport, &state)
            .await
            .unwrap_or_else(|e| panic!("{transport:?}: resume: {e}"));
        next.ping().await.expect("ping on the resumed session");
        assert_refused(resume(&matrix, transport, &state).await, "a used state");

        let current = next.reconnect_state();
        next.logout(false).await.expect("logout");
        assert!(
            matches!(
                resume(&matrix, transport, &current).await,
                Err(ClientError::PrimaryLoginRequired)
            ),
            "{transport:?}: a state after logout"
        );
    }
    matrix.shutdown().await;
}

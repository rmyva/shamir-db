//! Accounts, roles and groups through the shell against a real server.

use shamir_client::Client;
use shamir_client::ConnectOptions;
use zeroize::Zeroizing;

use super::parity::{asks_first, ok, ok_of, run_with_input, seeded};

const NEW_PASSWORD: &str = "shell-account-Passw0rd-1";

#[test]
fn shell_manages_accounts_and_groups() {
    let fixture = seeded("shell_manages_accounts_and_groups");
    let command = ["user", "create", "shellbob", "--yes"];
    let created = run_with_input(&fixture, Some(NEW_PASSWORD), &command);
    ok_of(&created, &command);
    assert!(!created.contains_canary(NEW_PASSWORD));

    let (addr, pin) = (fixture.tls_addr, fixture.pin);
    fixture.rt.run(async move {
        let client = Client::connect(ConnectOptions {
            addr,
            server_name: "localhost".into(),
            username: "shellbob".into(),
            password: Zeroizing::new(NEW_PASSWORD.as_bytes().to_vec()),
            accept_new_host: false,
            trusted_pin: Some(pin),
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        })
        .await
        .expect("the new account logs in");
        client.close().await;
    });

    let group = ok(&fixture, &["group", "create", "crew", "--yes"]);
    assert!(group["group_id"].is_string());
    ok(&fixture, &["group", "add", "crew", "shellbob", "--yes"]);
    ok(&fixture, &["group", "remove", "crew", "shellbob", "--yes"]);
    ok(&fixture, &["group", "rename", "crew", "team", "--yes"]);
    asks_first(&fixture, &["group", "drop", "team"]);
    ok(&fixture, &["group", "drop", "team", "--yes"]);

    ok(&fixture, &["role", "grant", "viewer", "shellbob", "--yes"]);
    ok(&fixture, &["role", "revoke", "viewer", "shellbob", "--yes"]);
    for flag in ["superuser", "replicator"] {
        for state in ["on", "off"] {
            ok(&fixture, &["user", flag, "shellbob", state, "--yes"]);
        }
    }

    asks_first(&fixture, &["user", "drop", "shellbob"]);
    ok(&fixture, &["user", "drop", "shellbob", "--yes"]);
    let users = ok(&fixture, &["user", "list"]);
    assert!(!users.to_string().contains("shellbob"));
}

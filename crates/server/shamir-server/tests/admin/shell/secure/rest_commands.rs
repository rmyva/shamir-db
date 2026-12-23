//! `rest ping` and `rest count` through the real shell against a server with
//! the REST listener on.

use shamir_server::config::RestListenerConfig;

use super::harness::{
    boot_with, run_shell, seed_catalogue, write_profile, DB_NAME, PLAIN_TABLE, REPO_NAME,
};
use super::state_data_common::{data, refusal};

#[test]
fn shell_rest_commands_use_the_rest_listener() {
    let fixture = boot_with(
        "shell_rest_commands_use_the_rest_listener",
        false,
        Default::default(),
        |config| {
            config.security.rest_listener = Some(RestListenerConfig {
                enabled: true,
                addr: "127.0.0.1:0".into(),
                authority: "127.0.0.1:0".into(),
                nonce_ttl_ms: 30_000,
            });
        },
        |_| None,
    )
    .0;
    seed_catalogue(&fixture);
    write_profile(&fixture);
    let rest = fixture.rest_addr().expect("REST listener bound");
    let authority = format!("127.0.0.1:{}", rest.port());

    let ping = run_shell(&fixture, &["rest", "ping", "--authority", &authority]);
    assert!(!ping.contains_canary(fixture.canary.as_str()));
    assert_eq!(data(&ping, "rest ping")["ok"].as_bool(), Some(true));

    let (db, repo, table) = (DB_NAME, REPO_NAME, PLAIN_TABLE);
    let over_session = run_shell(&fixture, &["data", "count", db, repo, table]);
    let over_rest = run_shell(
        &fixture,
        &["rest", "count", db, repo, table, "--authority", &authority],
    );
    assert!(!over_rest.contains_canary(fixture.canary.as_str()));
    assert_eq!(
        data(&over_rest, "rest count")["count"],
        data(&over_session, "data count")["count"],
    );

    let malformed = run_shell(&fixture, &["rest", "ping", "--authority", "EXAMPLE"]);
    refusal(&malformed, "rest ping", "usage", 1);
}

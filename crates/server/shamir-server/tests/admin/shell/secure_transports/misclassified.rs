//! Review item 3b: misclassified failures against the real listeners.
//!
//! A native WSS upgrade rejected BEFORE SCRAM (the decoy listener serves a
//! path the SDK never dials) is a CONNECTION failure (exit 2), never an
//! authentication failure.

use crate::shell_tests::harness::{run_shell, DB_NAME};
use crate::shell_tests::secure_fixture::{
    boot_secure, scan_operator_home, secret_suffix, write_secure_profile,
};

use super::capture::{assert_clean, error, CONNECT_FAILURE};

#[test]
fn shell_native_wss_wrong_path_is_connection_failure() {
    let fixture = boot_secure("shell_native_wss_wrong_path_is_connection_failure");
    let shell = &fixture.shell;
    // The decoy listener is a REAL native WSS endpoint whose served path is
    // one the SDK's fixed upgrade route never matches, so the upgrade is
    // rejected before any SCRAM byte is sent.
    write_secure_profile(shell, "wss", fixture.decoy_wss_addr, DB_NAME);
    let run = run_shell(shell, &["connect"]);
    error(&run, "connect", 2, "connection_failed", CONNECT_FAILURE);
    assert!(
        !run.contains_canary("authentication_failed"),
        "pre-SCRAM upgrade rejection misreported as authentication"
    );
    assert_clean(&run, shell.canary.as_str());
    scan_operator_home(
        shell,
        &[shell.canary.as_str(), secret_suffix(&shell.canary)],
    );
}

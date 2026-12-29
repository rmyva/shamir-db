//! Tests for the pure service-generation functions.
//!
//! These are cross-platform (run on Windows, Linux, macOS) and exercise
//! ONLY the generation logic — no OS side-effects.

use std::path::Path;

use super::*;

mod access_check_tests;
mod unit_text_tests;

#[test]
fn systemd_unit_contains_execstart_and_sigterm() {
    let exe = Path::new("/usr/local/bin/shamir-server");
    let config = Path::new("/etc/shamir/server.ktav");
    let unit = systemd_unit(exe, config, None);

    assert!(unit.contains("ExecStart="));
    assert!(unit.contains("/usr/local/bin/shamir-server"));
    assert!(unit.contains("--config"));
    assert!(unit.contains("/etc/shamir/server.ktav"));
    assert!(unit.contains("run"));
    assert!(unit.contains("KillSignal=SIGTERM"));
    assert!(unit.contains("WantedBy=multi-user.target"));
    assert!(unit.contains("After=network.target"));
    assert!(unit.contains("Type=notify"));
    assert!(unit.contains("Restart=on-failure"));

    assert!(unit.contains("LimitNOFILE=65536"));
    assert!(unit.contains("TimeoutStartSec=infinity"));
    // The drain and the bounded waits after it outlast systemd's default 90 s.
    assert!(unit.contains("TimeoutStopSec=180s"));

    // Without a user, no User= line should appear.
    assert!(!unit.contains("User="));
}

#[test]
fn systemd_unit_with_user() {
    let exe = Path::new("/usr/local/bin/shamir-server");
    let config = Path::new("/etc/shamir/server.ktav");
    let unit = systemd_unit(exe, config, Some("svc"));

    assert!(unit.contains("User=svc"));
}

#[test]
fn windows_image_path_quotes_and_appends_run_service() {
    let exe = Path::new(r"C:\Program Files\shamir-server.exe");
    let config = Path::new(r"C:\ProgramData\shamir\server.ktav");
    let image_path = windows_image_path(exe, config);

    assert!(image_path.starts_with('"'));
    assert!(
        image_path.ends_with("--service"),
        "expected image path to end with --service, got: {image_path}"
    );
    assert!(image_path.contains("run --service"));
    assert!(image_path.contains("--config"));
    assert!(image_path.contains(r"shamir-server.exe"));
    assert!(image_path.contains(r"server.ktav"));
}

#[test]
fn absolute_resolves_relative() {
    let rel = Path::new("some/relative/path.ktav");
    let abs = absolute(rel).expect("absolute should succeed for a relative path");
    assert!(abs.is_absolute(), "expected absolute, got {abs:?}");
    assert!(
        abs.ends_with("some/relative/path.ktav"),
        "expected path ending with the input, got {abs:?}"
    );
}

#[test]
fn absolute_idempotent_for_already_absolute() {
    let already = if cfg!(windows) {
        Path::new(r"C:\shamir\server.ktav")
    } else {
        Path::new("/etc/shamir/server.ktav")
    };
    let abs = absolute(already).expect("absolute should succeed");
    assert_eq!(abs, already);
}

#[test]
fn service_name_is_shamir_server() {
    assert_eq!(SERVICE_NAME, "shamir-server");
}

#[test]
fn launchd_plist_contains_label_and_paths() {
    let exe = Path::new("/opt/shamir/shamir-server");
    let config = Path::new("/etc/shamir/config.toml");
    let plist = launchd_plist(exe, config, None);

    assert!(plist.contains("<?xml version=\"1.0\""));
    assert!(plist.contains("<!DOCTYPE plist"));
    assert!(plist.contains("<key>Label</key>"));
    assert!(plist.contains("<string>com.shamir.server</string>"));
    assert!(plist.contains("<key>ProgramArguments</key>"));
    assert!(plist.contains("/opt/shamir/shamir-server"));
    assert!(plist.contains("--config"));
    assert!(plist.contains("/etc/shamir/config.toml"));
    assert!(plist.contains("<string>run</string>"));
    assert!(plist.contains("<key>RunAtLoad</key>"));
    assert!(plist.contains("<true/>"));
    assert!(plist.contains("<key>KeepAlive</key>"));
}

#[test]
fn rcd_script_contains_rcsubr_and_paths() {
    let exe = Path::new("/opt/shamir/shamir-server");
    let config = Path::new("/etc/shamir/config.toml");
    let script = rcd_script(exe, config, None);

    assert!(script.contains("#!/bin/sh"));
    assert!(script.contains("# PROVIDE: shamir_server"));
    assert!(script.contains("# REQUIRE: NETWORKING"));
    assert!(script.contains("# KEYWORD: shutdown"));
    assert!(script.contains(". /etc/rc.subr"));
    assert!(script.contains("name=\"shamir_server\""));
    assert!(script.contains("rcvar=\"shamir_server_enable\""));
    assert!(script.contains("pidfile="));
    assert!(script.contains("command=\"/usr/sbin/daemon\""));
    assert!(script.contains("command_args="));
    // daemon(8) `-r` flag: restart the child if it exits.
    assert!(
        script.contains("-r -P"),
        "expected daemon -r flag for restart-on-failure, got:\n{script}"
    );
    assert!(script.contains("/opt/shamir/shamir-server"));
    assert!(script.contains("/etc/shamir/config.toml"));
    assert!(script.contains("run"));
    assert!(script.contains("load_rc_config $name"));
    assert!(script.contains("run_rc_command \"$1\""));
}

/// Lines of the packaged unit that depend on its fixed data directory, or
/// size the host.
const NOT_GENERATED: [&str; 4] = [
    "ProtectSystem=strict",
    "ReadWritePaths=/var/lib/shamir-db /var/log/shamir-db",
    "MemoryMax=4G",
    "TasksMax=4096",
];

#[test]
fn generated_unit_keeps_the_protections_of_the_packaged_one() {
    let packaged = include_str!("../../../../../../deploy/shamir-db.service");
    let unit = systemd_unit(
        Path::new("/usr/local/bin/shamir-server"),
        Path::new("/etc/shamir/server.ktav"),
        Some("shamir"),
    );
    let hardening = packaged
        .lines()
        .skip_while(|line| !line.starts_with("NoNewPrivileges"))
        .take_while(|line| *line != "[Install]")
        .filter(|line| line.contains('=') && !line.starts_with('#'));
    for line in hardening.chain(["LimitCORE=0", "UMask=0077"]) {
        if !NOT_GENERATED.contains(&line) {
            assert!(unit.lines().any(|got| got == line), "missing {line}");
        }
    }
}

#[test]
fn a_server_installed_under_home_is_not_hidden_from_itself() {
    let unit = systemd_unit(
        Path::new("/home/op/shamir-server"),
        Path::new("/home/op/server.ktav"),
        None,
    );
    assert!(!unit.contains("ProtectHome"));
}

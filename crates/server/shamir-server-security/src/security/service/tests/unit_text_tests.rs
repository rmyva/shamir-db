//! Escaping, accounts and the service command line.

use std::path::{Path, PathBuf};

use super::super::*;

const EXE: &str = r#"/opt/a b%h$X"q'&<z>/shamir-server"#;
const CONFIG: &str = "/etc/shamir/server.ktav";

#[test]
fn systemd_unit_escapes_specifiers_quotes_and_turns_substitution_off() {
    let unit = systemd_unit(Path::new(EXE), Path::new(CONFIG), None);
    let line = unit.lines().find(|l| l.starts_with("ExecStart=")).unwrap();
    assert_eq!(
        line,
        r#"ExecStart=:"/opt/a b%%h$X\"q'&<z>/shamir-server" --config "/etc/shamir/server.ktav" run"#
    );
}

#[test]
fn plist_escapes_markup_and_carries_the_user() {
    let plist = launchd_plist(Path::new(EXE), Path::new(CONFIG), Some("svc"));
    assert!(plist.contains("&amp;&lt;z&gt;"));
    assert!(!plist.contains("<z>"));
    assert!(plist.contains("<key>UserName</key>\n    <string>svc</string>"));
    let bare = launchd_plist(Path::new(EXE), Path::new(CONFIG), None);
    assert!(!bare.contains("UserName"));
}

#[test]
fn rc_script_quotes_for_both_shell_passes_and_carries_the_user() {
    let script = rcd_script(Path::new("/opt/$(id)/s"), Path::new(CONFIG), Some("svc"));
    let line = script
        .lines()
        .find(|l| l.starts_with("command_args="))
        .unwrap();
    assert_eq!(
        line,
        r#"command_args='-r -u '\''svc'\'' -P /var/run/shamir_server.pid -f '\''/opt/$(id)/s'\'' --config '\''/etc/shamir/server.ktav'\'' run'"#
    );
}

#[test]
fn a_user_is_honoured_or_refused_never_dropped() {
    for os in ["linux", "macos", "freebsd"] {
        assert!(check_user_supported(os, Some("shamir")).is_ok(), "{os}");
    }
    for os in ["windows", "netbsd", "openbsd", "dragonfly", "illumos"] {
        assert!(check_user_supported(os, Some("shamir")).is_err(), "{os}");
        assert!(check_user_supported(os, None).is_ok(), "{os}");
    }
}

#[test]
fn account_names_and_paths_that_would_break_a_definition_are_refused() {
    for good in ["a", "_shamir", "svc-1.db", "HOST$"] {
        assert!(check_user_name(good).is_ok(), "{good}");
    }
    for bad in ["", "$", "-u", ".a", "a b", "a\nUser=root", "a'", "a<"] {
        assert!(check_user_name(bad).is_err(), "{bad:?}");
    }
    assert!(definition_path(Path::new("/a b/c")).is_ok());
    assert!(definition_path(Path::new("/a\nExecStartPre=x")).is_err());
}

#[test]
fn a_service_refuses_a_password_on_its_command_line() {
    let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(refuse_password_argument(&args(&["x", "--bootstrap-password", "p"])).is_err());
    assert!(refuse_password_argument(&args(&["x", "--bootstrap-password=p"])).is_err());
    assert!(refuse_password_argument(&args(&["x", "--bootstrap-password-stdin"])).is_ok());
    assert!(refuse_password_argument(&args(&[])).is_ok());
}

fn root() -> PathBuf {
    PathBuf::from(if cfg!(windows) {
        r"C:\shamir"
    } else {
        "/shamir"
    })
}

fn writes(data: &str, log: Option<PathBuf>) -> ServiceWrites {
    ServiceWrites {
        data_dir: Some(root().join(data)),
        log_file: log,
    }
}

#[test]
fn windows_grants_leave_the_program_and_config_folders_unwritable() {
    let exe = root().join("bin").join("shamir-server.exe");
    let config = root().join("etc").join("server.ktav");

    let grants = windows_grants(&exe, &config, &writes("data", None)).unwrap();
    assert_eq!(grants.len(), 3);
    assert!(grants[0].directory);
    assert!(!grants[1].directory && !grants[2].directory);

    let beside = root().join("etc").join("s.log");
    let grants = windows_grants(&exe, &config, &writes("data", Some(beside.clone()))).unwrap();
    assert_eq!(
        (grants[1].path.clone(), grants[1].directory),
        (beside, false)
    );

    let apart = root().join("log").join("s.log");
    let grants = windows_grants(&exe, &config, &writes("data", Some(apart))).unwrap();
    assert_eq!(grants[1].path, root().join("log"));
    assert!(grants[1].directory);

    for data in ["etc", "bin", ""] {
        assert!(windows_grants(&exe, &config, &writes(data, None)).is_err());
    }
    let relative = ServiceWrites {
        data_dir: Some("data".into()),
        log_file: None,
    };
    assert!(windows_grants(&exe, &config, &relative).is_err());
}

#[test]
fn a_log_named_like_the_program_or_config_is_refused() {
    let exe = root().join("bin").join("shamir-server.exe");
    let config = root().join("etc").join("server.ktav");
    for log in [exe.clone(), config.clone()] {
        assert!(
            windows_grants(&exe, &config, &writes("data", Some(log))).is_err(),
            "a grant on the program or the configuration must be refused"
        );
    }
}

#[cfg(windows)]
#[test]
fn a_log_with_windows_letter_case_is_refused_too() {
    let exe = root().join("bin").join("shamir-server.exe");
    let config = root().join("etc").join("server.ktav");
    let upper = root().join("etc").join("SERVER.KTAV");
    assert!(windows_grants(&exe, &config, &writes("data", Some(upper))).is_err());
    assert!(same_path(Path::new(r"C:\A"), Path::new(r"c:\a")));
    assert!(same_path(Path::new(r"C:\a\b"), Path::new("C:/a/b")));
    assert!(!same_path(Path::new(r"C:\a"), Path::new(r"C:\b")));
}

#[test]
fn a_default_log_named_like_the_config_is_refused() {
    let exe = root().join("bin").join("shamir-server.exe");
    let config = root().join("etc").join("shamir-server.log");
    assert!(
        windows_grants(&exe, &config, &writes("data", None)).is_err(),
        "the implicit default log would collide with the configuration"
    );
}

#[test]
fn a_log_with_its_own_name_still_gets_its_grant() {
    let exe = root().join("bin").join("shamir-server.exe");
    let config = root().join("etc").join("server.ktav");
    let beside = root().join("etc").join("shamir-server.log");
    let grants = windows_grants(&exe, &config, &writes("data", Some(beside.clone()))).unwrap();
    assert_eq!(
        (grants[1].path.clone(), grants[1].directory),
        (beside, false)
    );
    let grants = windows_grants(&exe, &config, &writes("data", None)).unwrap();
    assert_eq!(grants[1].path, config.with_file_name("shamir-server.log"));
}

#[test]
fn the_grant_names_the_service_account() {
    let grant = Grant {
        path: root(),
        directory: false,
    };
    assert_eq!(
        grant.icacls_arguments(),
        ["/grant".to_string(), format!("{WINDOWS_SERVICE_ACCOUNT}:M")]
    );
}

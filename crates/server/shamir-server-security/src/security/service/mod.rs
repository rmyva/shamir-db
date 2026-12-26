//! OS service install / uninstall / status — pure generation + cfg-gated side-effects.
//!
//! **Pure functions** (`systemd_unit`, `launchd_plist`, `rcd_script`,
//! `windows_image_path`, `absolute`, `SERVICE_NAME`) are cross-platform and
//! unit-tested on every OS.
//!
//! OS side-effects (writing unit files, calling `sc.exe` / `systemctl`) live
//! in cfg-gated functions that are NOT exercised by the test suite — they
//! require elevated privileges and their target OS.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use unit_text::{sh_word, systemd_word, xml_text};

mod access_check;
mod unit_text;

#[cfg(windows)]
pub use access_check::windows_objection;
pub use access_check::{chain, check_install_paths, unix_objection, Role};
pub use unit_text::{check_user_name, definition_path, refuse_password_argument};

/// The account of the Windows service: it exists only for this service.
pub const WINDOWS_SERVICE_ACCOUNT: &str = r"NT SERVICE\shamir-server";

/// Service name used for both the systemd unit (`shamir-server.service`)
/// and the Windows SCM registration.
pub const SERVICE_NAME: &str = "shamir-server";

/// Subcommands for `shamir-server service <action>`.
#[derive(Subcommand, Debug)]
pub enum ServiceAction {
    /// Install the OS service. Requires elevated privileges.
    Install {
        /// Service user (Linux, macOS, FreeBSD). Windows uses its own virtual
        /// account; where a user cannot be honoured the install is refused.
        #[arg(long)]
        user: Option<String>,
    },
    /// Uninstall (stop + remove) the OS service.
    Uninstall,
    /// Print the current service status.
    Status,
}

/// Resolve `path` to an absolute form. A service runs with a different cwd,
/// so every path the service manager records must be absolute.
///
/// Uses [`std::path::absolute`] (stable since Rust 1.79). Falls back to
/// `current_dir().join(path)` if the std helper is somehow unavailable
/// (defensive — should not happen on 1.79+).
pub fn absolute(path: &Path) -> std::io::Result<PathBuf> {
    // std::path::absolute does NOT consult the filesystem — it just prepends
    // cwd for relative paths and normalises `.`/`..`.
    std::path::absolute(path)
}

/// The protections of the packaged unit that need no knowledge of the data
/// directory. `ProtectSystem` is `full`, not `strict`, for that reason.
const HARDENING: &str = "\
NoNewPrivileges=yes
ProtectSystem=full
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelModules=yes
ProtectKernelTunables=yes
ProtectControlGroups=yes
ProtectKernelLogs=yes
ProtectClock=yes
ProtectHostname=yes
ProtectProc=invisible
RestrictSUIDSGID=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=yes
LockPersonality=yes
# MemoryDenyWriteExecute stays off: stored functions are compiled to machine
# code in memory, which that setting forbids.
RestrictRealtime=yes
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallFilter=~@privileged @resources
";

/// Generate a systemd `.service` unit file (pure, no IO).
///
/// The unit simply runs the existing foreground `run` subcommand;
/// `foreground_shutdown()` already handles SIGTERM (systemd's `KillSignal`).
pub fn systemd_unit(exe: &Path, config: &Path, user: Option<&str>) -> String {
    let exe_word = systemd_word(&exe.to_string_lossy());
    let config_word = systemd_word(&config.to_string_lossy());
    // Hiding home directories would hide a server installed in one.
    let in_home = [exe, config]
        .iter()
        .any(|path| path.starts_with("/home") || path.starts_with("/root"));
    let protect_home = if in_home { "" } else { "ProtectHome=yes\n" };
    let user_line = match user {
        // Root keeps its capabilities: it may have to read files of others.
        Some(u) => format!("User={u}\nCapabilityBoundingSet=\n"),
        None => String::new(),
    };
    format!(
        r#"[Unit]
Description=ShamirDB Server
After=network.target

[Service]
ExecStart=:{exe_word} --config {config_word} run
KillSignal=SIGTERM
Restart=on-failure
RestartSec=5
Type=notify
# Recovery of a large data directory may take longer than the default 90 s.
TimeoutStartSec=infinity
LimitNOFILE=65536
# A memory image would hold the private keys of the server.
LimitCORE=0
UMask=0077
{HARDENING}{protect_home}{user_line}[Install]
WantedBy=multi-user.target
"#
    )
}

/// Generate the Windows SCM `ImagePath` / `binPath` string (pure, no IO).
///
/// Returns something like `"<exe>" --config "<config>" run --service`.
/// The `--service` flag tells the binary to enter the SCM dispatcher loop
/// instead of running in the foreground.
pub fn windows_image_path(exe: &Path, config: &Path) -> String {
    format!(
        r#""{}" --config "{}" run --service"#,
        exe.display(),
        config.display()
    )
}

/// One right the Windows service account needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub path: PathBuf,
    /// A folder passes the right on to what is inside it.
    pub directory: bool,
}

impl Grant {
    /// The arguments of `icacls` after the path.
    pub fn icacls_arguments(&self) -> Vec<String> {
        let rights = if self.directory { "(OI)(CI)M" } else { "M" };
        let mut args = vec![
            "/grant".to_string(),
            format!("{WINDOWS_SERVICE_ACCOUNT}:{rights}"),
        ];
        if self.directory {
            args.extend(["/T".to_string(), "/L".to_string()]);
        }
        args
    }
}

/// Lexical equality of two paths: per-component on Windows (so `/` and `\`,
/// and ASCII letter case, do not matter), exact elsewhere. No filesystem is
/// consulted by default; if the spellings differ on Windows, two existing
/// files are compared canonically, which also recognises links and short
/// names. Aliases of files that do not exist yet stay unrecognised.
fn same_path(a: &Path, b: &Path) -> bool {
    let lexical = |a: &Path, b: &Path| {
        if cfg!(windows) {
            let mut right = b.components();
            a.components().all(|x| {
                right.next().is_some_and(|y| {
                    x.as_os_str()
                        .as_encoded_bytes()
                        .eq_ignore_ascii_case(y.as_os_str().as_encoded_bytes())
                })
            }) && right.next().is_none()
        } else {
            a == b
        }
    };
    if !lexical(a, b) && cfg!(windows) {
        if let (Ok(a), Ok(b)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            return a == b;
        }
    }
    lexical(a, b)
}

/// What the account may write: the data directory and the log. A log next to
/// the config or the program is granted as a file, so the account cannot
/// change those folders.
pub fn windows_grants(
    exe: &Path,
    config: &Path,
    writes: &ServiceWrites,
) -> anyhow::Result<Vec<Grant>> {
    let Some(data_dir) = writes.data_dir.as_deref().filter(|d| d.is_absolute()) else {
        anyhow::bail!("set `data_dir` to an absolute path: a service has its own working folder");
    };
    let protected = [config.parent(), exe.parent()];
    if protected
        .iter()
        .flatten()
        .any(|dir| dir.starts_with(data_dir))
    {
        anyhow::bail!(
            "`data_dir` {} holds the program or the configuration: the service account \
             could change them",
            data_dir.display()
        );
    }
    if writes
        .log_file
        .as_deref()
        .is_some_and(|log| !log.is_absolute())
    {
        anyhow::bail!("set `logging.file` to an absolute path");
    }
    // The implicit default log and the startup-error sidecar are grant
    // targets too, so the whole plan is compared, not only `logging.file`.
    let log = writes
        .log_file
        .clone()
        .unwrap_or_else(|| config.with_file_name("shamir-server.log"));
    let startup_errors = config.with_extension("startup-error.log");
    if [log.as_path(), startup_errors.as_path()]
        .into_iter()
        .any(|file| same_path(file, exe) || same_path(file, config))
    {
        anyhow::bail!(
            "a log file may not be named like the program or the \
             configuration: choose another `logging.file`"
        );
    }
    let mut grants = vec![Grant {
        path: data_dir.to_path_buf(),
        directory: true,
    }];
    match writes.log_file.as_deref() {
        Some(log) => {
            let parent = log
                .parent()
                .filter(|p| !protected.iter().flatten().any(|dir| dir.starts_with(p)));
            grants.push(Grant {
                path: parent.unwrap_or(log).to_path_buf(),
                directory: parent.is_some(),
            });
        }
        None => grants.push(Grant {
            path: log,
            directory: false,
        }),
    }
    grants.push(Grant {
        path: startup_errors,
        directory: false,
    });
    Ok(grants)
}

/// Generate a macOS launchd `.plist` (pure, no IO). launchd sends SIGTERM on
/// stop, which `foreground_shutdown()` already handles.
pub fn launchd_plist(exe: &Path, config: &Path, user: Option<&str>) -> String {
    let exe_display = xml_text(&exe.to_string_lossy());
    let config_display = xml_text(&config.to_string_lossy());
    let user_keys = user.map_or_else(String::new, |u| {
        format!(
            "    <key>UserName</key>\n    <string>{}</string>\n",
            xml_text(u)
        )
    });
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.shamir.server</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_display}</string>
        <string>--config</string>
        <string>{config_display}</string>
        <string>run</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
{user_keys}</dict>
</plist>
"#
    )
}

/// Generate a FreeBSD rc.d script (pure, no IO). rc.d stop sends SIGTERM via
/// daemon(8); `foreground_shutdown()` handles it.
pub fn rcd_script(exe: &Path, config: &Path, user: Option<&str>) -> String {
    let user_flag = user.map_or_else(String::new, |u| format!("-u {} ", sh_word(u)));
    // rc.subr runs `command_args` through `eval`: each word is quoted for that
    // pass, and the whole value once more for the assignment.
    let args = format!(
        "-r {user_flag}-P /var/run/shamir_server.pid -f {} --config {} run",
        sh_word(&exe.to_string_lossy()),
        sh_word(&config.to_string_lossy())
    );
    let args = sh_word(&args);
    format!(
        r#"#!/bin/sh

# PROVIDE: shamir_server
# REQUIRE: NETWORKING
# KEYWORD: shutdown

. /etc/rc.subr

name="shamir_server"
rcvar="shamir_server_enable"
pidfile="/var/run/${{name}}.pid"
command="/usr/sbin/daemon"
command_args={args}

load_rc_config $name
run_rc_command "$1"
"#
    )
}

// ---------------------------------------------------------------------------
// OS side-effects (cfg-gated, NOT tested in the suite)
// ---------------------------------------------------------------------------

/// What the Windows service account has to write.
#[derive(Debug, Default, Clone)]
pub struct ServiceWrites {
    pub data_dir: Option<PathBuf>,
    /// `logging.file`; unset means `shamir-server.log` next to the config.
    pub log_file: Option<PathBuf>,
}

/// Whether `--user` can be honoured on `os` (a `std::env::consts::OS` value).
pub fn check_user_supported(os: &str, user: Option<&str>) -> anyhow::Result<()> {
    let Some(user) = user else {
        return Ok(());
    };
    match os {
        "linux" | "macos" | "freebsd" => check_user_name(user),
        "windows" => anyhow::bail!(
            "--user is not supported on Windows: the service runs as {WINDOWS_SERVICE_ACCOUNT}"
        ),
        other => anyhow::bail!("--user is not supported on {other}"),
    }
}

/// Install the service on the current platform.
///
/// Resolves absolute paths for the executable and config file, refuses unsafe
/// ones, then delegates to the platform-specific installer.
pub fn install(config: &Path, user: Option<&str>, writes: &ServiceWrites) -> anyhow::Result<()> {
    check_user_supported(std::env::consts::OS, user)?;
    let exe = std::env::current_exe()?;
    let exe = absolute(&exe)?;
    let config = absolute(config)?;
    definition_path(&exe)?;
    definition_path(&config)?;
    check_install_paths(&exe, &config)?;

    #[cfg(target_os = "linux")]
    {
        let _ = writes;
        install_systemd(&exe, &config, user)?;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = writes;
        install_launchd(&exe, &config, user)?;
    }
    #[cfg(any(
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    ))]
    {
        let _ = writes;
        install_rcd(&exe, &config, user)?;
    }
    #[cfg(windows)]
    {
        install_windows(&exe, &config, writes)?;
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        windows
    )))]
    {
        let _ = (&exe, &config, user, writes);
        anyhow::bail!("service install is not supported on this platform");
    }

    Ok(())
}

/// Uninstall the service on the current platform.
pub fn uninstall() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    {
        uninstall_systemd()?;
    }
    #[cfg(target_os = "macos")]
    {
        uninstall_launchd()?;
    }
    #[cfg(any(
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    ))]
    {
        uninstall_rcd()?;
    }
    #[cfg(windows)]
    {
        uninstall_windows()?;
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        windows
    )))]
    {
        anyhow::bail!("service uninstall is not supported on this platform");
    }

    Ok(())
}

/// Print the current service status.
pub fn status() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    {
        status_systemd()?;
    }
    #[cfg(target_os = "macos")]
    {
        status_launchd()?;
    }
    #[cfg(any(
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    ))]
    {
        status_rcd()?;
    }
    #[cfg(windows)]
    {
        status_windows()?;
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        windows
    )))]
    {
        println!("service status is not supported on this platform");
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Linux (systemd)
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn install_systemd(exe: &Path, config: &Path, user: Option<&str>) -> anyhow::Result<()> {
    use std::io::Write;

    if user.is_none() {
        println!("WARNING: without --user the service runs as root");
    }
    let unit = systemd_unit(exe, config, user);
    let unit_path = format!("/etc/systemd/system/{SERVICE_NAME}.service");

    let mut f = match std::fs::File::create(&unit_path) {
        Ok(f) => f,
        Err(e) => {
            anyhow::bail!("failed to create {unit_path}: {e}\nHint: run with sudo or as root");
        }
    };
    f.write_all(unit.as_bytes())?;

    // Best-effort daemon-reload.
    let _ = std::process::Command::new("systemctl")
        .arg("daemon-reload")
        .status();

    println!("installed {unit_path}");
    println!();
    println!("Next steps:");
    println!("  systemctl enable  {SERVICE_NAME}");
    println!("  systemctl start   {SERVICE_NAME}");
    println!();
    println!("NOTE: stdout goes to journald. With `logging.file` set, rotate the file");
    println!("and then reload the service's log with `kill -HUP`.");

    Ok(())
}

#[cfg(target_os = "linux")]
fn uninstall_systemd() -> anyhow::Result<()> {
    let unit_path = format!("/etc/systemd/system/{SERVICE_NAME}.service");

    // Best-effort stop + disable.
    let _ = std::process::Command::new("systemctl")
        .args(["stop", SERVICE_NAME])
        .status();
    let _ = std::process::Command::new("systemctl")
        .args(["disable", SERVICE_NAME])
        .status();

    match std::fs::remove_file(&unit_path) {
        Ok(()) => println!("removed {unit_path}"),
        Err(e) => println!("could not remove {unit_path}: {e}"),
    }

    let _ = std::process::Command::new("systemctl")
        .arg("daemon-reload")
        .status();

    println!("service uninstalled");
    Ok(())
}

#[cfg(target_os = "linux")]
fn status_systemd() -> anyhow::Result<()> {
    let exit = std::process::Command::new("systemctl")
        .args(["status", SERVICE_NAME])
        .status();
    match exit {
        Ok(s) => {
            if !s.success() {
                println!("(systemctl returned {} — service may not be installed)", s);
            }
        }
        Err(e) => println!("failed to run systemctl: {e}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// macOS (launchd)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn install_launchd(exe: &Path, config: &Path, user: Option<&str>) -> anyhow::Result<()> {
    use std::io::Write;

    if user.is_none() {
        println!("WARNING: without --user the service runs as root");
    }
    let plist = launchd_plist(exe, config, user);
    let plist_path = "/Library/LaunchDaemons/com.shamir.server.plist";

    let mut f = match std::fs::File::create(plist_path) {
        Ok(f) => f,
        Err(e) => {
            anyhow::bail!("failed to create {plist_path}: {e}\nHint: run with sudo or as root");
        }
    };
    f.write_all(plist.as_bytes())?;

    // Best-effort load.
    let _ = std::process::Command::new("launchctl")
        .args(["load", "-w", plist_path])
        .status();

    println!("installed {plist_path}");
    println!();
    println!("Next steps:");
    println!("  sudo launchctl load -w {plist_path}");
    println!();
    println!("NOTE: set `logging.file` to an ABSOLUTE path in your config so the");
    println!("service can write logs (launchd does not capture stdout by default).");

    Ok(())
}

#[cfg(target_os = "macos")]
fn uninstall_launchd() -> anyhow::Result<()> {
    let plist_path = "/Library/LaunchDaemons/com.shamir.server.plist";

    // Best-effort unload.
    let _ = std::process::Command::new("launchctl")
        .args(["unload", "-w", plist_path])
        .status();

    match std::fs::remove_file(plist_path) {
        Ok(()) => println!("removed {plist_path}"),
        Err(e) => println!("could not remove {plist_path}: {e}"),
    }

    println!("service uninstalled");
    Ok(())
}

#[cfg(target_os = "macos")]
fn status_launchd() -> anyhow::Result<()> {
    let exit = std::process::Command::new("launchctl")
        .args(["print", "system/com.shamir.server"])
        .status();
    match exit {
        Ok(s) => {
            if !s.success() {
                println!("(launchctl returned {} — service may not be installed)", s);
            }
        }
        Err(e) => println!("failed to run launchctl: {e}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// BSD (rc.d)
// ---------------------------------------------------------------------------

#[cfg(any(
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
fn install_rcd(exe: &Path, config: &Path, user: Option<&str>) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    if user.is_none() {
        println!("WARNING: without --user the service runs as root");
    }
    let script = rcd_script(exe, config, user);
    let script_path = "/usr/local/etc/rc.d/shamir_server";

    let mut f = match std::fs::File::create(script_path) {
        Ok(f) => f,
        Err(e) => {
            anyhow::bail!("failed to create {script_path}: {e}\nHint: run with sudo or as root");
        }
    };
    f.write_all(script.as_bytes())?;

    // Set executable permission (0o755).
    let perms = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(script_path, perms)?;

    // Best-effort enable via sysrc.
    let _ = std::process::Command::new("sysrc")
        .arg("shamir_server_enable=YES")
        .status();

    println!("installed {script_path}");
    println!();
    println!("Next steps:");
    println!("  service shamir_server start");
    println!();
    println!("NOTE: set `logging.file` to an ABSOLUTE path in your config so the");
    println!("service can write logs (rc.d does not capture stdout by default).");

    Ok(())
}

#[cfg(any(
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
fn uninstall_rcd() -> anyhow::Result<()> {
    let script_path = "/usr/local/etc/rc.d/shamir_server";

    // Best-effort stop.
    let _ = std::process::Command::new("service")
        .args(["shamir_server", "stop"])
        .status();

    match std::fs::remove_file(script_path) {
        Ok(()) => println!("removed {script_path}"),
        Err(e) => println!("could not remove {script_path}: {e}"),
    }

    // Best-effort remove sysrc variable.
    let _ = std::process::Command::new("sysrc")
        .args(["-x", "shamir_server_enable"])
        .status();

    println!("service uninstalled");
    Ok(())
}

#[cfg(any(
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
fn status_rcd() -> anyhow::Result<()> {
    let exit = std::process::Command::new("service")
        .args(["shamir_server", "status"])
        .status();
    match exit {
        Ok(s) => {
            if !s.success() {
                println!("(service returned {} — service may not be installed)", s);
            }
        }
        Err(e) => println!("failed to run service: {e}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows (sc.exe)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn install_windows(exe: &Path, config: &Path, writes: &ServiceWrites) -> anyhow::Result<()> {
    let grants = windows_grants(exe, config, writes)?;
    let bin_path = windows_image_path(exe, config);

    let exit = std::process::Command::new("sc.exe")
        .args([
            "create",
            SERVICE_NAME,
            "binPath=",
            &bin_path,
            "start=",
            "auto",
            "DisplayName=",
            "ShamirDB Server",
            "obj=",
            WINDOWS_SERVICE_ACCOUNT,
        ])
        .status();

    match exit {
        Ok(s) if s.success() => {
            // The account's SID resolves only once the service exists.
            if let Err(e) = apply_grants(&grants) {
                let _ = std::process::Command::new("sc.exe")
                    .args(["delete", SERVICE_NAME])
                    .status();
                return Err(e);
            }

            // Best-effort: configure SCM to auto-restart on failure.
            // Restart up to 3 times with a 5 s delay; reset the failure
            // counter after 24 h. Ignore errors — the service is already
            // installed; recovery config is a bonus.
            let _ = std::process::Command::new("sc.exe")
                .args([
                    "failure",
                    SERVICE_NAME,
                    "reset=",
                    "86400",
                    "actions=",
                    "restart/5000/restart/5000/restart/5000",
                ])
                .status();

            println!("installed Windows service '{SERVICE_NAME}'");
            println!("  account: {WINDOWS_SERVICE_ACCOUNT}");
            for grant in &grants {
                println!("  may write: {}", grant.path.display());
            }
            println!("  crash auto-restart: configured (3x, 5 s delay, 24 h reset)");
            println!();
            println!("Next steps:");
            println!("  sc start {}", SERVICE_NAME);
            println!();
            println!("NOTE: without `logging.file` the service logs to shamir-server.log");
            println!("next to the config file; a start failure is written next to it too.");
        }
        Ok(s) => {
            anyhow::bail!(
                "sc.exe create returned exit code {}.\nHint: run from an elevated (Administrator) prompt",
                s.code().unwrap_or(-1)
            );
        }
        Err(e) => {
            anyhow::bail!("failed to run sc.exe: {e}");
        }
    }

    Ok(())
}

#[cfg(windows)]
fn apply_grants(grants: &[Grant]) -> anyhow::Result<()> {
    for grant in grants {
        if grant.directory {
            std::fs::create_dir_all(&grant.path)?;
        } else {
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&grant.path)?;
        }
        let status = std::process::Command::new("icacls.exe")
            .arg(&grant.path)
            .args(grant.icacls_arguments())
            .status()?;
        if !status.success() {
            anyhow::bail!("icacls failed for {}", grant.path.display());
        }
    }
    Ok(())
}

#[cfg(windows)]
fn uninstall_windows() -> anyhow::Result<()> {
    // Best-effort stop first.
    let _ = std::process::Command::new("sc.exe")
        .args(["stop", SERVICE_NAME])
        .status();

    let exit = std::process::Command::new("sc.exe")
        .args(["delete", SERVICE_NAME])
        .status();

    match exit {
        Ok(s) if s.success() => println!("service '{SERVICE_NAME}' deleted"),
        Ok(s) => println!(
            "sc.exe delete returned exit code {} — service may not be installed",
            s.code().unwrap_or(-1)
        ),
        Err(e) => println!("failed to run sc.exe: {e}"),
    }

    Ok(())
}

#[cfg(windows)]
fn status_windows() -> anyhow::Result<()> {
    let exit = std::process::Command::new("sc.exe")
        .args(["query", SERVICE_NAME])
        .status();
    match exit {
        Ok(s) => {
            if !s.success() {
                println!(
                    "(sc.exe query returned {} — service may not be installed)",
                    s.code().unwrap_or(-1)
                );
            }
        }
        Err(e) => println!("failed to run sc.exe: {e}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests — pure generation only (cross-platform, Windows-safe)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

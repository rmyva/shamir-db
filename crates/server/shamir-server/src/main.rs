//! ShamirDB production server binary.
//!
//! Boot orchestration lives in [`shamir_server::server::ServerLauncher`] —
//! `main` itself is intentionally tiny: parse CLI, install rustls crypto
//! provider, init tracing, hand the [`Config`] to the launcher, then wait
//! for SIGINT/SIGTERM.

// Native-Rust global allocator. Production-tuned `LargeCacheConfig`:
//   - 2 GiB per-shard budget — caps RSS while accommodating burst 1 MB
//     msgpack frames
//   - 512 MiB headroom — anti-thrash floor on steady-state QueryValues
//   - 500 ms decay interval + 25 % rate — release large buffers briskly
//     after queries complete
//   - Lazy mode — event-driven, no background thread (we already run a
//     full tokio runtime)
const ALLOCATOR_CONFIG: sefer_alloc::LargeCacheConfig = sefer_alloc::LargeCacheConfig::new()
    .budget_bytes(2 * 1024 * 1024 * 1024)
    .headroom_bytes(512 * 1024 * 1024)
    .decay_interval_ms(500)
    .decay_rate_percent(25)
    .mode(sefer_alloc::LargeCacheMode::Lazy);

#[global_allocator]
static GLOBAL: sefer_alloc::SeferAlloc = sefer_alloc::SeferAlloc::with_config(ALLOCATOR_CONFIG);

#[cfg(test)]
#[path = "../../shamir-server-security/src/security/service/tests/bootstrap_cli_tests.rs"]
mod bootstrap_cli_tests;
#[path = "../../shamir-server-security/src/security/service/bootstrap_stdin.rs"]
mod bootstrap_stdin;
#[path = "../shell/mod.rs"]
mod shell;

use shamir_types::core::own_frame::on_heap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use clap::Parser;
use zeroize::Zeroizing;

use shamir_server::backup;
use shamir_server::backup::BackupError as Failure;
use shamir_server::config::Config;
use shamir_server::doctor;
use shamir_server::logging::sink_mode_for;
use shamir_server::offline_access::OfflineAccess;
use shamir_server::quarantine_release::ReleaseError;
use shamir_server::restore::RestoreReport;
use shamir_server::server::{BootstrapMode, Cli, Subcmd};
use shamir_server::service::ServiceAction;

use crate::shell::terminal::{secret, SecretSource};

fn bootstrap_argv_warning_needed(argv_password: &Option<String>) -> bool {
    argv_password.is_some()
}

fn bootstrap_mode(
    skip: bool,
    argv_password: Option<String>,
    stdin_password: Option<Zeroizing<Vec<u8>>>,
    username: Option<String>,
    token_path: Option<PathBuf>,
) -> BootstrapMode {
    if skip {
        BootstrapMode::Skip
    } else if let Some(password) =
        stdin_password.or_else(|| argv_password.map(|pw| Zeroizing::new(pw.into_bytes())))
    {
        BootstrapMode::Password {
            username: username
                .unwrap_or_else(|| shamir_server::bootstrap::DEFAULT_BOOTSTRAP_NAME.to_string()),
            password,
        }
    } else {
        BootstrapMode::RandomToken {
            username,
            token_path,
        }
    }
}

/// The new password of a released account: a hidden prompt, asked twice, on
/// a terminal; else one line of stdin. Never argv, never logged.
fn read_new_password(user: &str) -> Result<Zeroizing<Vec<u8>>, ReleaseError> {
    let terminal = secret::os_terminal();
    let mut stderr = std::io::stderr();
    let mut read = |source: SecretSource| {
        secret::read_secret_with_writer(source, terminal, &mut stderr)
            .map_err(|_| ReleaseError::NewPassword("could not be read"))
    };
    if !std::io::stdin().is_terminal() {
        return read(SecretSource::Stdin);
    }
    eprintln!("new password for {user}");
    let first = read(SecretSource::Prompt)?;
    eprintln!("repeat the new password");
    if *read(SecretSource::Prompt)? != *first {
        return Err(ReleaseError::NewPassword("entries differ"));
    }
    Ok(first)
}

/// `--yes`, or the word typed on a terminal; else no.
fn confirm_key_replacement(assumed: bool) -> bool {
    if assumed {
        return true;
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("stdin is not a terminal: pass --yes to confirm");
        return false;
    }
    eprintln!(
        "replace the server identity key? Every client, shell profile and follower \
         will refuse this server until it has the new pin. Type yes to continue:"
    );
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && line.trim() == "yes"
}

fn restore_report_lines(report: &RestoreReport, data_dir: &Path) -> Vec<String> {
    let mut lines = vec![
        format!(
            "restore ok: {} files, {} bytes restored → {}, {} user(s) had sessions invalidated, {} quarantined",
            report.files_restored,
            report.bytes_restored,
            data_dir.display(),
            report.users_invalidated,
            report.users_quarantined
        ),
        "restored credentials are quarantined — release each account with \
         `release-quarantine` (it asks for a new password) before it can log in"
            .to_string(),
    ];
    if let Some(pre) = &report.pre_restore_backup {
        lines.push(format!(
            "pre-restore data preserved at {} — remove manually once satisfied",
            pre.display()
        ));
    }
    if !report.excluded_repositories.is_empty() {
        lines.push(format!(
            "excluded repositories: {}",
            report.excluded_repositories.join(", ")
        ));
    }
    lines
}

/// Final stdout report for the offline commands: checked write AND flush,
/// like the batch shell envelope. A failed delivery is exit 1 with a
/// best-effort stderr note — never a panic, so the shutdown-drain handler
/// cannot misreport a broken stdout pipe as exit 70 (report #2697).
fn emit_final_report(line: &str, completed: &str) -> u8 {
    emit_final_report_to(
        &mut std::io::stdout(),
        &mut std::io::stderr(),
        line,
        completed,
    )
}

fn emit_final_report_to(
    out: &mut dyn Write,
    err: &mut dyn Write,
    line: &str,
    completed: &str,
) -> u8 {
    match writeln!(out, "{line}").and_then(|()| out.flush()) {
        Ok(()) => 0,
        // Best-effort: a broken stderr must not panic either.
        Err(_) => {
            let _ = writeln!(
                err,
                "shamir-server: the final stdout write failed; {completed} \
                 already completed and its result is published (exit 1)"
            );
            1
        }
    }
}

/// The shutdown-drain panic arm: one best-effort stderr line, then the
/// abnormal report (report #2698).
fn panic_exit(err: &mut dyn Write) -> (u8, bool) {
    let _ = writeln!(
        err,
        "shamir-server: the shutdown drain panicked; exiting 70"
    );
    (shamir_server::runtime::PANIC_EXIT_CODE, true)
}

#[cfg(test)]
#[path = "tests/observability/final_report_tests.rs"]
mod final_report_tests;
#[cfg(test)]
#[path = "tests/observability/restore_report_tests.rs"]
mod restore_report_tests;

fn main() -> std::process::ExitCode {
    match run_main() {
        Ok(code) => std::process::ExitCode::from(code),
        Err(error) => {
            // Best-effort: a closed stderr must not turn the ordinary error
            // path into a panic of its own.
            let _ = writeln!(std::io::stderr(), "{error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run_main() -> anyhow::Result<u8> {
    // Early `shell` / `backup-verify` dispatch, immediately before
    // `Cli::parse()` (design §2, §4.7): neither needs server config, logging
    // or a data directory, so `--config` is not required. Match the first
    // argument EXACTLY: a later token goes through clap and is rejected below.
    // A flag token (one starting with `--`) is never accepted as the
    // `backup-verify` path: it is refused as a usage error instead.
    let mut raw_args = std::env::args_os();
    let _argv0 = raw_args.next();
    let first = raw_args.next();
    if first.as_deref() == Some(std::ffi::OsStr::new("shell")) {
        return Ok(shell::run(raw_args));
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("backup-verify")) {
        let mut rest = raw_args;
        let Some(snapshot) = rest.next() else {
            eprintln!("{BACKUP_VERIFY_USAGE}");
            return Ok(1);
        };
        if snapshot.to_string_lossy().starts_with("--") {
            eprintln!("{BACKUP_VERIFY_USAGE}");
            return Ok(1);
        }
        if rest.next().is_some() {
            eprintln!("{BACKUP_VERIFY_USAGE}");
            return Ok(1);
        }
        return Ok(backup_verify(PathBuf::from(snapshot)));
    }

    let cli = Cli::parse();

    // A `shell` token anywhere but the first argument falls through to clap;
    // reject it before any configuration/logging/runtime work.
    if matches!(cli.command.as_ref(), Some(Subcmd::Shell)) {
        anyhow::bail!("`shell` must be the first argument: run `shamir-server shell ...`");
    }

    if matches!(cli.command.as_ref(), Some(Subcmd::BackupVerify { .. })) {
        anyhow::bail!(
            "`backup-verify` must be the first argument: run `shamir-server backup-verify SNAPSHOT`"
        );
    }

    if matches!(cli.command.as_ref(), Some(Subcmd::Check)) {
        let config = Config::from_file(&cli.config)?;
        config.check_for_start()?;
        println!("{config:#?}");
        println!(
            "config ok. SIGHUP re-reads logging.level and reopens logging.file; \
             every other key needs a restart"
        );
        return Ok(0);
    }

    if let Some(Subcmd::FormatMigrate(args)) = cli.command.as_ref() {
        let mut config = Config::from_file(&cli.config)?;
        config.validate()?;
        if let Some(ref log_file) = config.logging.file {
            let path = std::path::Path::new(log_file);
            if !path.is_absolute() {
                config.logging.file = Some(
                    shamir_server::service::absolute(path)?
                        .to_str()
                        .ok_or_else(|| anyhow::anyhow!("log file path is not valid UTF-8"))?
                        .to_owned(),
                );
            }
        }
        let _access = enter_data_dir(cli.command.as_ref(), &mut config)?;
        shamir_server::migrate::run(&config, args)?;
        return Ok(0);
    }

    // Windows SCM dispatcher: the SCM starts the process with `--service`
    // and expects a blocking `StartServiceCtrlDispatcher` call on the main
    // thread BEFORE any tokio runtime exists.
    #[cfg(windows)]
    if matches!(cli.command, Some(Subcmd::Run { service: true })) {
        return shamir_server::windows_service::run();
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(shamir_server::config::worker_threads()?)
        .enable_all()
        .build()?;
    // A panic unwinding out of the polled drain must NOT unwind past the
    // runtime owner: ordinary runtime destruction during an unwind can run
    // while detached work is live. Catch it here and take the SAME bounded
    // runtime shutdown as the error path, mapping the panic to the unclean
    // exit code 70. The data-directory lock is leaked by the owner guard (a
    // panicking owner never consumes it), so the OS keeps the lock until the
    // process exits.
    let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // The Windows main thread has 1 MiB: build the server future apart.
        rt.block_on(on_heap(|| run_async(cli)))
    })) {
        Ok(result) => result,
        Err(_panic) => {
            // The panic-mapped result flows through the SAME
            // `exits_through_bounded_shutdown` decision: the abnormal-report
            // flag (exit code 70) is what selects the bounded runtime
            // shutdown below.
            Ok(panic_exit(&mut std::io::stderr()))
        }
    };
    // A failed run — OR an abnormal shutdown report (exit code 70) — can leave
    // a detached blocking job (a stalled final snapshot flush inside the
    // store): dropping the runtime would wait for it without a bound and the
    // error would never be printed. Both leave through the SAME bounded
    // runtime shutdown; the data-directory lock is leaked by the owner guard,
    // so the OS keeps it until the process is gone.
    if shamir_server::runtime::exits_through_bounded_shutdown(
        result.is_err(),
        result
            .as_ref()
            .ok()
            .map(|(_, report_abnormal)| *report_abnormal),
    ) {
        rt.shutdown_timeout(shamir_server::runtime::EXIT_RUNTIME_SHUTDOWN_TIMEOUT);
    }
    result.map(|(code, _)| code)
}

/// Root's rights (Unix) or unchecked reparse points (Windows) end here for a
/// command that works in a data directory. It then gets the path that was
/// checked, never the one that was asked for.
fn enter_data_dir(command: Option<&Subcmd>, config: &mut Config) -> anyhow::Result<OfflineAccess> {
    let access = shamir_server::offline_access::enter_for_command(command, &config.data_dir)?;
    if let Some(notice) = access.notice() {
        // Best-effort: a closed stderr must not panic the notice away.
        let _ = writeln!(std::io::stderr(), "{notice}");
    }
    // `logical-import` checked its `--target`, not the configured directory.
    let import = matches!(command, Some(Subcmd::LogicalImport(_)));
    if let Some(checked) = access.path().filter(|_| !import) {
        // A log file inside the data directory keeps being inside it.
        let asked = shamir_server::service::absolute(&config.data_dir)?;
        if let Some(log) = config.logging.file.clone().map(PathBuf::from) {
            if let Some(name) = log
                .file_name()
                .filter(|_| log.parent() == Some(asked.as_path()))
            {
                config.logging.file = checked.join(name).to_str().map(str::to_owned);
            }
        }
        config.data_dir = checked.to_path_buf();
    }
    Ok(access)
}

/// A file refused under the identity of the data's owner says what it needs.
fn explained<T, E>(result: Result<T, E>, access: &OfflineAccess) -> anyhow::Result<T>
where
    E: std::error::Error + Send + Sync + 'static,
{
    result.map_err(|error| match access.rights_hint() {
        Some(hint) => anyhow::Error::new(error).context(hint),
        None => error.into(),
    })
}

/// Fixed usage line for the standalone `backup-verify` command (stderr; the
/// argv value is never echoed).
const BACKUP_VERIFY_USAGE: &str = "usage: shamir-server backup-verify SNAPSHOT";

/// Label column width of the `backup-verify` report.
const BACKUP_VERIFY_LABEL_WIDTH: usize = 16;

/// `backup-verify SNAPSHOT` (design `admin-shell.md` §4.7): the manual,
/// read-only offline snapshot check. Nothing boots, no data directory is
/// opened, no network is used and no config is read. It verifies
/// `manifest.json` and hashes every listed file, so it is NOT cheap; it runs
/// with the OS rights of the invoking user and modifies nothing. Exit codes:
/// 0 verified, 1 usage, 5 the snapshot did not verify.
fn backup_verify(snapshot: PathBuf) -> u8 {
    match shamir_server::backup::verify_manifest(&snapshot) {
        Ok(report) => {
            report_line("result", "verified");
            report_line("kind", backup_kind(report.kind));
            report_line("files_checked", &report.files_checked.to_string());
            report_line("total_bytes", &report.total_bytes.to_string());
            if let Some(epoch) = report.format_epoch {
                report_line("format_epoch", &epoch.to_string());
            }
            report_line(
                "note",
                "verification hashed every listed file; it is not a cheap check",
            );
            0
        }
        Err(error) => {
            report_line("result", "failed");
            report_line("error_class", backup_error_class(&error));
            report_line(
                "note",
                "the snapshot must not be restored or trusted; nothing was modified",
            );
            5
        }
    }
}

/// One `label  value` report line on stdout, with a fixed label column.
fn report_line(label: &str, value: &str) {
    println!(
        "{label:<width$}  {value}",
        width = BACKUP_VERIFY_LABEL_WIDTH
    );
}

/// The two manifest kinds the verifier distinguishes.
fn backup_kind(kind: shamir_server::backup::online::manifest::BackupKind) -> &'static str {
    match kind {
        shamir_server::backup::online::manifest::BackupKind::Offline => "offline",
        shamir_server::backup::online::manifest::BackupKind::Online => "online",
    }
}

/// Bounded corruption class of one verification failure. The library's
/// message text is never printed; a variant this build does not name reports
/// the general `corrupt` class.
fn backup_error_class(error: &shamir_server::backup::BackupError) -> &'static str {
    match error {
        Failure::Io(_) => "io",
        Failure::SourceMissing(_) => "source_missing",
        Failure::SourceNotDir(_) => "source_not_dir",
        Failure::ManifestMissing(_) => "manifest_missing",
        Failure::ManifestInvalid(_) => "manifest_invalid",
        Failure::ChecksumMismatch { .. } => "checksum_mismatch",
        Failure::UnmanifestedFile(_) => "unmanifested_file",
        Failure::UnsupportedManifestFormatVersion { .. } => "unsupported_manifest_format_version",
        Failure::UnsafeManifestPath(_) => "unsafe_manifest_path",
        Failure::ManagedSnapshotNotExported(_) => "managed_snapshot",
        Failure::CacheManifestPath(_) => "cache_manifest_path",
        Failure::DuplicateManifestEntry(_) => "duplicate_manifest_entry",
        Failure::WalSeqGap { .. } => "wal_sequence_gap",
        _ => "corrupt",
    }
}

async fn run_async(cli: Cli) -> anyhow::Result<(u8, bool)> {
    // Install rustls crypto provider (required by tokio-rustls; second call
    // is a harmless no-op).
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    // Load + validate config so we can configure tracing from it.
    let config = Config::from_file(&cli.config)?;
    config.validate()?;

    // Non-blocking logging: log events flow through a lock-free MPSC
    // channel to a background writer thread so emitting never blocks a
    // worker. The guard must live until process exit for a clean flush.
    //
    // RM-6: if `logging.file` is a relative path, resolve it to absolute
    // *before* init so a service (which runs with a different cwd) writes
    // where the operator intended.
    let mut config = config;
    if let Some(ref rel) = config.logging.file {
        let p = std::path::Path::new(rel);
        if !p.is_absolute() {
            config.logging.file = Some(
                shamir_server::service::absolute(p)?
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("log file path is not valid UTF-8"))?
                    .to_string(),
            );
        }
    }
    // Offline subcommands take the data-directory lock (or refuse it) and must
    // not create any file before their preconditions and their lock hold, so
    // they get no file sink. `Run` / `None` are the server path.
    //
    // Exhaustive on purpose — no `_` arm and no `matches!`: a new `Subcmd`
    // variant must state which sink it gets instead of silently inheriting
    // one (a compile error is the point).
    //
    // The `FormatMigrate`, `Shell` and `BackupVerify` arms below are
    // UNREACHABLE for this selection — all three return earlier in this
    // function — and are listed only to keep the match exhaustive.
    let offline = match cli.command {
        Some(
            Subcmd::Restore { .. }
            | Subcmd::ReleaseQuarantine { .. }
            | Subcmd::RecoverSuperuser { .. }
            | Subcmd::ReplaceServerKey { .. }
            | Subcmd::JackPublicKey
            | Subcmd::Backup { .. }
            | Subcmd::LogicalExport(_)
            | Subcmd::LogicalImport(_)
            | Subcmd::ReplicationSeedExport { .. }
            | Subcmd::ReplicationSeedHolds { .. }
            | Subcmd::ReplicationSeedInstall { .. }
            | Subcmd::ReplicationSeedVerify { .. }
            | Subcmd::AccessTree { .. }
            | Subcmd::Service { .. }
            | Subcmd::Doctor { .. }
            | Subcmd::FormatMigrate(_)
            | Subcmd::BackupVerify { .. }
            | Subcmd::Check
            | Subcmd::Shell,
        ) => true,
        Some(Subcmd::Run { .. }) | None => false,
    };
    // The ONE boot path for both server entries: it refuses a sink that would
    // land in the audit-log namespace (nothing is opened for a refused sink),
    // then installs the subscriber. `SinkMode::StdoutOnly` — every offline
    // command — never validates, opens, creates or stat-s the path at all.
    let _log_guard = shamir_server::logging::boot_logging(
        &config.logging,
        &config.data_dir,
        sink_mode_for(offline),
    )?;

    // Before any command opens the data directory.
    let access = enter_data_dir(cli.command.as_ref(), &mut config)?;

    // Subcommand dispatch — `backup` / `access-tree` exit without booting
    // the server.
    match cli.command {
        Some(Subcmd::LogicalExport(mut args)) => {
            if let Some(checked) = access.output() {
                args.output = checked.to_path_buf();
            }
            let cancel = tokio_util::sync::CancellationToken::new();
            let mut operation = on_heap(|| {
                shamir_server::logical_dump::export(&config.data_dir, &args, cancel.clone())
            });
            let report = tokio::select! {
                result = &mut operation => result?,
                signal = tokio::signal::ctrl_c() => {
                    signal?;
                    cancel.cancel();
                    // Join, never detach offline recovery or lose its lock.
                    operation.await?
                }
            };
            let line = format!(
                "logical-export verified: {} items, {} bytes",
                report.items, report.bytes
            );
            let code = emit_final_report(&line, "the logical export");
            return Ok((code, false));
        }
        Some(Subcmd::LogicalImport(mut args)) => {
            if let Some(checked) = access.path() {
                args.target = checked.to_path_buf();
            }
            let cancel = tokio_util::sync::CancellationToken::new();
            let mut operation =
                on_heap(|| shamir_server::logical_import::import(args, cancel.clone()));
            let report = tokio::select! {
                result = &mut operation => result?,
                signal = tokio::signal::ctrl_c() => {
                    signal?;
                    cancel.cancel();
                    // Join, never detach the staged import or lose its lock.
                    operation.await?
                }
            };
            access.finish()?;
            let line = format!(
                "logical-import {} published: {} items, {} bytes, access settings [{}]{}",
                report.database,
                report.items,
                report.bytes,
                report.access_settings.join(", "),
                if report.published {
                    ""
                } else {
                    " (idempotent retry)"
                }
            );
            let context = if report.published {
                "the logical import"
            } else {
                "the logical import (idempotent retry)"
            };
            let code = emit_final_report(&line, context);
            return Ok((code, false));
        }
        Some(Subcmd::ReplicationSeedExport {
            db,
            repo,
            out,
            hold_hours,
        }) => {
            let out = access.output().map_or(out, Path::to_path_buf);
            let digest = on_heap(|| {
                shamir_server::replication_seed::export(
                    &config.data_dir,
                    &db,
                    &repo,
                    &out,
                    hold_hours,
                )
            })
            .await?;
            println!("manifest sha256: {digest}");
            println!("journal hold: {hold_hours} h");
            return Ok((0, false));
        }
        Some(Subcmd::ReplicationSeedHolds { db, repo, release }) => {
            let holds = on_heap(|| {
                shamir_server::offline_access::journal_holds(
                    &config.data_dir,
                    &db,
                    &repo,
                    release.as_deref(),
                )
            })
            .await?;
            let now = shamir_db::engine::repo::SeedHold::now_ms();
            for hold in &holds {
                let owner = hold.follower.as_ref().map_or_else(
                    || "export".to_owned(),
                    |follower| format!("follower {:?} of {:?}", follower.node_id, follower.user),
                );
                println!(
                    "hold {}: {owner}, from version {}, expires in {} s",
                    hold.id,
                    hold.floor,
                    hold.expires_at_ms.saturating_sub(now) / 1000
                );
            }
            println!("journal holds: {}", holds.len());
            return Ok((0, false));
        }
        Some(Subcmd::ReplicationSeedInstall {
            db,
            repo,
            artifact,
            manifest_digest,
            subscription,
        }) => {
            let receipt = on_heap(|| {
                shamir_server::replication_seed::install_subscription(
                    &config.data_dir,
                    &db,
                    &repo,
                    &artifact,
                    &manifest_digest,
                    &subscription,
                )
            })
            .await?;
            println!("installed manifest sha256: {}", receipt.artifact_digest);
            return Ok((0, false));
        }
        Some(Subcmd::ReplicationSeedVerify {
            dir,
            manifest_digest,
        }) => {
            let digest =
                tokio::task::spawn_blocking(move || shamir_server::replication_seed::verify(&dir))
                    .await??;
            if manifest_digest
                .as_ref()
                .is_some_and(|expected| expected != &digest)
            {
                anyhow::bail!("trusted manifest digest mismatch");
            }
            println!("manifest sha256: {digest}");
            return Ok((0, false));
        }
        Some(Subcmd::Backup { to }) => {
            let to = access.output().map_or(to, Path::to_path_buf);
            let report = explained(backup::backup(&config.data_dir, &to), &access)?;
            println!(
                "backup ok: {} files, {} bytes → {}",
                report.files_copied,
                report.bytes_copied,
                report.dest_dir.display()
            );
            println!("format stamp: {}", report.format_stamp);
            return Ok((0, false));
        }
        Some(Subcmd::Restore { from, force }) => {
            let restored =
                shamir_server::restore::restore_with_record(&from, &config.data_dir, force);
            let (report, unrecorded) = explained(restored, &access)?;
            if let Some(why) = unrecorded {
                eprintln!("warning: the restore is not in the server audit log: {why}");
            }
            access.finish()?;
            for line in restore_report_lines(&report, &config.data_dir) {
                println!("{line}");
            }
            return Ok((0, false));
        }
        Some(Subcmd::ReleaseQuarantine { user, actor }) => {
            let prompt_user = user.clone();
            let report = shamir_server::quarantine_release::run(
                &config.data_dir,
                &shamir_server::quarantine_release::QuarantineReleaseArgs { user, actor },
                &config.kdf_defaults,
                || read_new_password(&prompt_user),
            )?;
            println!(
                "quarantine release ok: {} → {}",
                report.user,
                if report.released {
                    "new password set; authentication keys are revoked and must be enrolled again"
                } else {
                    "already released"
                }
            );
            return Ok((0, false));
        }
        Some(Subcmd::RecoverSuperuser { user, actor }) => {
            let report = shamir_server::superuser_recovery::run(
                &config.data_dir,
                &shamir_server::superuser_recovery::SuperuserRecoveryArgs { user, actor },
                &config.kdf_defaults,
                shamir_server::superuser_recovery::process_is_privileged,
            )?;
            println!(
                "superuser recovery ok: {}, {} authentication key(s) revoked",
                report.user, report.revoked_keys
            );
            println!(
                "one-time token (shown only now, valid 24 hours): {}",
                report.token.as_str()
            );
            println!(
                "start the server, log in as {} with the token as the password and set a new \
                 password (the old password is the token)",
                report.user
            );
            return Ok((0, false));
        }
        Some(Subcmd::JackPublicKey) => {
            let report = explained(
                shamir_server::jack_public_key::run(&config.data_dir),
                &access,
            )?;
            println!("{report}");
            return Ok((0, false));
        }
        Some(Subcmd::ReplaceServerKey { yes, actor }) => {
            let replaced = shamir_server::server_key::run(
                &config.data_dir,
                &shamir_server::server_key::ReplaceServerKeyArgs { actor },
                || confirm_key_replacement(yes),
            );
            let report = explained(replaced, &access)?;
            if let Some(why) = &report.unrecorded {
                eprintln!(
                    "warning: the replacement is not complete in the server audit log: {why}"
                );
            }
            println!("{report}");
            return Ok((0, false));
        }
        Some(Subcmd::AccessTree {
            depth,
            db,
            pretty,
            connect,
            server_name,
            user,
            password,
        }) => {
            let args = shamir_server::access_tree::AccessTreeArgs {
                depth,
                db,
                pretty,
                connect,
                server_name,
                user,
                password,
            };
            on_heap(|| shamir_server::access_tree::run(&config, &args)).await?;
            return Ok((0, false));
        }
        Some(Subcmd::Service { action }) => {
            match action {
                ServiceAction::Install { user } => {
                    shamir_server::service::install(&cli.config, user.as_deref())?;
                }
                ServiceAction::Uninstall => {
                    shamir_server::service::uninstall()?;
                }
                ServiceAction::Status => {
                    shamir_server::service::status()?;
                }
            }
            return Ok((0, false));
        }
        Some(Subcmd::Doctor {
            db,
            repo,
            table,
            apply,
            accept_loss,
            pretty,
            json,
        }) => {
            let args = doctor::DoctorArgs {
                db,
                repo,
                table,
                apply,
                accept_loss,
                pretty,
                json,
            };
            on_heap(|| shamir_server::doctor::run(&config, &args)).await?;
            return Ok((0, false));
        }
        Some(Subcmd::Check) => {
            anyhow::bail!("check dispatch must occur before logging initialization")
        }
        Some(Subcmd::FormatMigrate(_)) => {
            anyhow::bail!("format-migrate dispatch must occur before logging initialization")
        }
        Some(Subcmd::Shell) => {
            anyhow::bail!("`shell` must be the first argument: run `shamir-server shell ...`")
        }
        Some(Subcmd::BackupVerify { .. }) => {
            anyhow::bail!(
                "`backup-verify` must be the first argument: run `shamir-server backup-verify SNAPSHOT`"
            )
        }
        Some(Subcmd::Run { .. }) | None => {}
    }

    tracing::info!(data_dir = ?config.data_dir, "shamir-server boot");

    // Construct bootstrap policy from CLI flags.
    let stdin_password = if cli.bootstrap_password_stdin {
        Some(
            tokio::task::spawn_blocking(|| bootstrap_stdin::read_password(std::io::stdin().lock()))
                .await??,
        )
    } else {
        None
    };
    let argv_password_used = bootstrap_argv_warning_needed(&cli.bootstrap_password);
    if argv_password_used {
        tracing::warn!("--bootstrap-password supplied via argv may be visible in process lists and shell history; prefer --bootstrap-password-stdin or the default random-token file");
    }
    let bootstrap = bootstrap_mode(
        cli.skip_bootstrap,
        cli.bootstrap_password,
        stdin_password,
        cli.bootstrap_user,
        cli.bootstrap_token_path,
    );

    // SIGHUP → live log-level reload.  Unix-only (no SIGHUP on Windows).
    // The task runs until the process exits; `_sighup_task` keeps the
    // `JoinHandle` alive so clippy's `let_underscore_future` is satisfied.
    #[cfg(unix)]
    let _sighup_task = {
        let config_path = cli.config.clone();
        tokio::spawn(async move {
            use tokio::signal::unix::{signal, SignalKind};
            let mut hup = match signal(SignalKind::hangup()) {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("SIGHUP handler unavailable: {e}");
                    return;
                }
            };
            while hup.recv().await.is_some() {
                match shamir_server::config::Config::from_file(&config_path) {
                    Ok(c) => {
                        shamir_server::logging::reload(&c.logging);
                        tracing::info!(level = %c.logging.level, "SIGHUP: reloaded log level");
                    }
                    Err(e) => tracing::warn!("SIGHUP: config reload failed: {e}"),
                }
            }
        })
    };

    // The process exit code is this report's `exit_code()`; nothing forces the
    // exit. The runtime is dropped normally after `serve` returned — which is
    // why `serve` waits for the scheduled-backup worker and keeps the
    // single-instance data-directory lock until that worker finished.
    on_heap(|| {
        shamir_server::runtime::serve(
            config,
            bootstrap,
            shamir_server::runtime::foreground_shutdown(),
            shamir_server::runtime::notify_ready,
        )
    })
    .await
    // The bool is the report's abnormality, surfaced for the bounded runtime
    // shutdown decision in `main`.
    .map(|report| (report.exit_code(), !report.is_clean()))
}

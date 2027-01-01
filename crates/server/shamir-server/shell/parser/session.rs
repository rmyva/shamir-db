//! Session establishment and the secret-source policy (design §§4.1, §6):
//! the sticky session state, the injected context behind [`run_scripted`],
//! profile validation, secret-source resolution, and the interruption /
//! request-budget wrappers around every await.

use std::future::Future;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use zeroize::Zeroizing;

use shamir_client::CredentialKey;

use super::grammar::{AuthKind, Mode, ShellArgs};
use crate::shell::commands::data::OpenTx;
use crate::shell::connect;
use crate::shell::connect::{Profile, SessionClient};
use crate::shell::output::ShellError;
use crate::shell::terminal::secret::Terminal;
use crate::shell::terminal::{self, SecretSource};

/// Where `password change` reads its two passwords.
#[derive(Clone, Copy)]
pub(super) enum PasswordInput {
    /// The no-echo prompt; the new password is typed twice.
    Prompt,
    /// Two further lines of standard input.
    Stdin,
}

/// An attempted session without a live client stays dead until explicit connect.
pub(super) struct Session {
    pub(super) auth: AuthKind,
    pub(super) live: Option<(Profile, SessionClient)>,
    /// The database of the export job THIS session started (interactive
    /// `export online start`): the envelope database of its later
    /// `export online status` / `cancel` (`jobs.rs::status_envelope`).
    pub(super) job_database: Option<String>,
    /// The interactive transaction this session holds open.
    pub(super) tx: Option<OpenTx>,
}

/// Injectable environment behind [`super::run_scripted`]: injected input,
/// stderr, terminal adapter and profile root (see the fields).
pub(super) struct Ctx<'a> {
    pub(super) input: &'a mut dyn Read,
    pub(super) stderr: &'a mut dyn Write,
    pub(super) terminal: &'a dyn Terminal,
    pub(super) profile_root: Option<&'a Path>,
}

impl Ctx<'_> {
    /// One fixed, locally authored text block to the context's stderr.
    pub(super) fn write_fixed(&mut self, text: &str) {
        let _ = self.stderr.write_all(text.as_bytes());
        let _ = self.stderr.flush();
    }

    /// Confirms a destructive user drop with one exact, untrimmed line.
    pub(super) fn confirm_stored_name(&mut self, stored: &str) -> Result<(), ShellError> {
        match super::input::read_line_bounded(&mut *self.input) {
            super::input::ReadLine::Line(line) if line == stored => Ok(()),
            super::input::ReadLine::Line(_) => Err(ShellError::StoredNameMismatch),
            _ => Err(ShellError::ConfirmationRequired),
        }
    }

    /// Loads one profile through the injected root (or operator directory).
    pub(super) fn load_profile(&self, name: &str) -> Result<Profile, ShellError> {
        match self.profile_root {
            Some(root) => connect::load_from(root, name),
            None => connect::load(name),
        }
    }

    /// Local confirmation for one state-changing command. An explicit `yes`
    /// accepts; batch mode without it is the fixed typed
    /// [`ShellError::ConfirmationRequired`] refusal; interactive mode writes
    /// `prompt` and accepts only one bounded line whose trimmed text is
    /// exactly `yes` (anything else, including EOF, is the same refusal).
    pub(super) fn confirm(
        &mut self,
        mode: Mode,
        yes: bool,
        prompt: &str,
    ) -> Result<(), ShellError> {
        if yes {
            return Ok(());
        }
        match mode {
            Mode::Batch => Err(ShellError::ConfirmationRequired),
            Mode::Interactive => {
                let _ = self.stderr.write_all(prompt.as_bytes());
                let _ = self.stderr.flush();
                match super::input::read_line_bounded(&mut *self.input) {
                    super::input::ReadLine::Line(line) if line.trim() == "yes" => Ok(()),
                    _ => Err(ShellError::ConfirmationRequired),
                }
            }
        }
    }
}

/// Bound of the closing logout: the command's outcome is already settled.
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(5);

/// Log out the live session before it is dropped: the shell can never resume
/// it, and left behind it counts against the account's session cap for a
/// minute. Best effort. cancel-safe: NO.
pub(super) fn end_session(session: &mut Option<Session>, runtime: &tokio::runtime::Runtime) {
    let Some((_, client)) = session.as_mut().and_then(|state| state.live.take()) else {
        return;
    };
    runtime.block_on(async {
        let _ = tokio::time::timeout(LOGOUT_TIMEOUT, client.logout(false)).await;
    });
}

/// Ensures a live session (implicit dial when none); the routing database
/// is validated before any dial or secret read; a failed implicit dial
/// sticks the disconnected sentinel.
pub(super) fn with_session<'a>(
    shell: &ShellArgs,
    mode: Mode,
    session: &'a mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    require_database: bool,
    ctx: &mut Ctx<'_>,
) -> Result<(&'a Profile, &'a SessionClient), ShellError> {
    if session.is_none() {
        let auth = shell.auth;
        *session = Some(Session {
            auth,
            live: None,
            job_database: None,
            tx: None,
        });
        let live = establish_profile(shell, mode, (auth, None), runtime, require_database, ctx)?;
        *session = Some(Session {
            auth,
            live: Some(live),
            job_database: None,
            tx: None,
        });
    }
    let (profile, client) = session
        .as_ref()
        .and_then(|state| state.live.as_ref())
        .ok_or(ShellError::Connection)?;
    Ok((profile, client))
}

/// Validate the profile and transport before reading any secret.
pub(super) fn establish_profile(
    shell: &ShellArgs,
    mode: Mode,
    (auth, name): (AuthKind, Option<&str>),
    runtime: &tokio::runtime::Runtime,
    require_database: bool,
    ctx: &mut Ctx<'_>,
) -> Result<(Profile, SessionClient), ShellError> {
    auth.check()?;
    let name = name.or(shell.profile.as_deref()).ok_or(ShellError::Usage)?;
    let profile = ctx.load_profile(name)?;
    if require_database && profile.database.is_none() {
        return Err(ShellError::Usage);
    }
    let client = match auth {
        AuthKind::Scram => {
            let connection = connect::prepare(&profile)
                .map_err(|refusal| show_presented_pin(refusal, &profile, runtime, ctx))?;
            let secret = read_secret(shell, mode, auth, ctx)?;
            runtime.block_on(interruptible(async move {
                connection
                    .connect(secret)
                    .await
                    .map(SessionClient::new)
                    .map_err(connect::request_error)
            }))?
        }
        AuthKind::Key => {
            let connection = connect::prepare_key(&profile)
                .map_err(|refusal| show_presented_pin(refusal, &profile, runtime, ctx))?;
            let credential = read_credential(shell, mode, ctx)?;
            runtime.block_on(interruptible(async move {
                connection
                    .connect_key(credential)
                    .await
                    .map(SessionClient::new)
                    .map_err(connect::request_error)
            }))?
        }
        AuthKind::Browser => return Err(ShellError::Deferred),
        AuthKind::Resume => return Err(ShellError::Resume),
    };
    Ok((profile, client))
}

/// A profile without a pin is refused either way. Before that, show the pin
/// the server presents and how to accept it; no secret is read or sent.
fn show_presented_pin(
    refusal: ShellError,
    profile: &Profile,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
) -> ShellError {
    if refusal != ShellError::MissingPin {
        return refusal;
    }
    let Ok(probe) = connect::prepare_unpinned(profile) else {
        return refusal;
    };
    match runtime.block_on(interruptible(probe.presented_pin())) {
        Ok(pin) => {
            let pin = hex::encode(pin);
            ctx.write_fixed(&format!(
                "server presented pin: {pin}\nverify it over a trusted channel, then add \
                 `pin: {pin}` to the profile\n"
            ));
            refusal
        }
        Err(ShellError::Interrupted) => ShellError::Interrupted,
        // Unreachable or no SCRAM challenge: the missing pin stands alone.
        Err(_) => refusal,
    }
}

/// The input of `password change`: the no-echo prompt, or standard input in
/// batch mode. Never argv, a descriptor or the environment.
pub(super) fn password_input(shell: &ShellArgs, mode: Mode) -> Result<PasswordInput, ShellError> {
    check_secret_conflict(shell)?;
    if mode == Mode::Interactive || shell.secret_prompt {
        Ok(PasswordInput::Prompt)
    } else if shell.secret_stdin {
        Ok(PasswordInput::Stdin)
    } else {
        Err(ShellError::PasswordSource)
    }
}

/// The password of a new account: the prompt asks twice, stdin gives one
/// further line.
pub(super) fn read_new_password(
    input: PasswordInput,
    ctx: &mut Ctx<'_>,
) -> Result<Zeroizing<Vec<u8>>, ShellError> {
    match input {
        PasswordInput::Stdin => {
            terminal::secret::read_secret_with_writer(SecretSource::Stdin, ctx.terminal, ctx.stderr)
        }
        PasswordInput::Prompt => {
            let new = terminal::secret::read_password_prompt_with_writer(
                ctx.terminal,
                ctx.stderr,
                b"new password: ",
            )?;
            let again = terminal::secret::read_password_prompt_with_writer(
                ctx.terminal,
                ctx.stderr,
                b"repeat new password: ",
            )?;
            if *again != *new {
                return Err(ShellError::PasswordMismatch);
            }
            Ok(new)
        }
    }
}

/// The current and the new password.
type PasswordPair = (Zeroizing<Vec<u8>>, Zeroizing<Vec<u8>>);

pub(super) fn read_password_change(
    input: PasswordInput,
    ctx: &mut Ctx<'_>,
) -> Result<PasswordPair, ShellError> {
    match input {
        PasswordInput::Stdin => {
            let mut line = || {
                terminal::secret::read_secret_with_writer(
                    SecretSource::Stdin,
                    ctx.terminal,
                    ctx.stderr,
                )
            };
            Ok((line()?, line()?))
        }
        PasswordInput::Prompt => {
            let mut prompt = |label: &[u8]| {
                terminal::secret::read_password_prompt_with_writer(ctx.terminal, ctx.stderr, label)
            };
            let current = prompt(b"current password: ")?;
            let new = prompt(b"new password: ")?;
            if *prompt(b"repeat new password: ")? != *new {
                return Err(ShellError::PasswordMismatch);
            }
            Ok((current, new))
        }
    }
}

/// Reads the login private key (key auth): `--key-file PATH` or the hidden
/// prompt, not both; never stdin, an fd or the environment.
fn read_credential(
    shell: &ShellArgs,
    mode: Mode,
    ctx: &mut Ctx<'_>,
) -> Result<CredentialKey, ShellError> {
    if shell.key_file.is_some() && shell.secret_prompt {
        return Err(ShellError::SecretSourceConflict);
    }
    read_credential_source(shell.key_file.as_deref(), shell, mode, ctx)
}

/// Shared private-key source policy for key login and `key enroll`: only
/// `--key-file PATH` or the no-echo prompt is accepted. Any other explicit
/// secret source is `KeySourceRequired`.
pub(super) fn read_credential_source(
    key_file: Option<&str>,
    shell: &ShellArgs,
    mode: Mode,
    ctx: &mut Ctx<'_>,
) -> Result<CredentialKey, ShellError> {
    read_credential_source_inner(key_file, shell, mode, ctx, false)
}

/// Enrollment opts into exact-length raw seed parsing; key login retains its
/// existing text/hex-only input behavior. The new key is another secret than
/// that of the login: with a `key_file`, `--secret-prompt` asks for the login
/// secret only.
pub(super) fn read_enrollment_credential_source(
    key_file: Option<&str>,
    shell: &ShellArgs,
    mode: Mode,
    ctx: &mut Ctx<'_>,
) -> Result<CredentialKey, ShellError> {
    read_credential_source_inner(key_file, shell, mode, ctx, true)
}

fn read_credential_source_inner(
    key_file: Option<&str>,
    shell: &ShellArgs,
    mode: Mode,
    ctx: &mut Ctx<'_>,
    allow_raw_seed: bool,
) -> Result<CredentialKey, ShellError> {
    check_secret_conflict(shell)?;
    if shell.secret_stdin || shell.secret_fd.is_some() || shell.secret_env.is_some() {
        return Err(ShellError::KeySourceRequired);
    }
    if let Some(path) = key_file {
        if !valid_key_path(path) {
            return Err(ShellError::Usage);
        }
        return if allow_raw_seed {
            connect::read_enrollment_credential_file(path, ctx.stderr)
        } else {
            connect::read_credential_file(path, ctx.stderr)
        };
    }
    if shell.secret_prompt || mode == Mode::Interactive {
        return connect::read_credential_prompt(ctx.terminal, ctx.stderr);
    }
    Err(ShellError::KeySourceRequired)
}

fn valid_key_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 4096 && !path.chars().any(char::is_control)
}

fn read_secret(
    shell: &ShellArgs,
    mode: Mode,
    auth: AuthKind,
    ctx: &mut Ctx<'_>,
) -> Result<Zeroizing<Vec<u8>>, ShellError> {
    let source = secret_source(shell, mode, auth)?;
    terminal::secret::read_secret_with_writer(source, ctx.terminal, ctx.stderr)
}

/// Resolves the secret source: no clap ArgGroup — multiple explicit
/// selectors are the typed [`ShellError::SecretSourceConflict`] refusal;
/// the hidden prompt is the default ONLY interactively; `--secret-fd` is
/// Unix-only and refused before any secret read or network activity.
fn secret_source(
    shell: &ShellArgs,
    mode: Mode,
    auth: AuthKind,
) -> Result<SecretSource, ShellError> {
    check_secret_conflict(shell)?;
    if shell.key_file.is_some() {
        return Err(ShellError::SecretSourceConflict);
    }
    #[cfg(windows)]
    if shell.secret_fd.is_some() {
        return Err(ShellError::SecretFdWindows);
    }
    if let Some(fd) = shell.secret_fd {
        let fd = i32::try_from(fd).map_err(|_| ShellError::Usage)?;
        return Ok(SecretSource::Fd(fd));
    }
    if shell.secret_stdin {
        return Ok(SecretSource::Stdin);
    }
    if let Some(name) = shell.secret_env.as_deref() {
        return match (auth, name) {
            (AuthKind::Scram, "SHAMIR_SHELL_PASSWORD") => Ok(SecretSource::Env),
            _ => Err(ShellError::Usage),
        };
    }
    if shell.secret_prompt || mode == Mode::Interactive {
        Ok(SecretSource::Prompt)
    } else {
        Err(ShellError::InsecureSecret)
    }
}

/// Mutual-exclusion check for the secret-source selectors; also called by
/// the local `profile` commands (which never read a secret).
pub(super) fn check_secret_conflict(shell: &ShellArgs) -> Result<(), ShellError> {
    let explicit = usize::from(shell.secret_stdin)
        + usize::from(shell.secret_fd.is_some())
        + usize::from(shell.secret_env.is_some())
        + usize::from(shell.secret_prompt);
    if explicit > 1 {
        return Err(ShellError::SecretSourceConflict);
    }
    Ok(())
}

/// Connectors own the dial and handshake budgets; this only adds Ctrl+C. A
/// `future` that handles Ctrl+C itself has the first word: `log --follow` ends
/// with what it has collected.
/// cancel-safe: NO — the caller abandons the client on cancellation.
pub(super) async fn interruptible<T>(
    future: impl Future<Output = Result<T, ShellError>>,
) -> Result<T, ShellError> {
    tokio::select! {
        biased;
        outcome = future => outcome,
        _ = tokio::signal::ctrl_c() => Err(ShellError::Interrupted),
    }
}

/// A long operation (`Work::is_long`) has no deadline, only Ctrl+C; every
/// other command gets [`guarded`]. cancel-safe: NO.
pub(super) async fn bounded<T>(
    long: bool,
    future: impl Future<Output = Result<T, ShellError>>,
) -> Result<T, ShellError> {
    if long {
        interruptible(future).await
    } else {
        guarded(future).await
    }
}

/// The handshake-phase budget (TLS + authentication) is owned entirely by
/// the SCRAM connector (`shell/connect/scram.rs`); per-command requests use the
/// 60 s request deadline below. Expiry of that budget is a CONNECTION
/// failure: a locally elapsed budget proves nothing about dispatch, and §5
/// exit 7 (timeout after send / unknown outcome) is reserved for an actual
/// returned HTTP 408 or an elapsed per-command request deadline.
///
/// Apply the request deadline only after establishment. On expiry the caller
/// drops the session rather than retrying an operation that may have been sent.
pub(super) async fn guarded<T>(
    future: impl Future<Output = Result<T, ShellError>>,
) -> Result<T, ShellError> {
    tokio::time::timeout(connect::REQUEST_TIMEOUT, interruptible(future))
        .await
        .map_err(|_| ShellError::Timeout)?
}

#[cfg(test)]
#[path = "../tests/commands/maintenance/user_drop_session_tests.rs"]
mod user_drop_session_tests;

#[cfg(test)]
#[path = "../tests/commands/maintenance/long_operation_tests.rs"]
mod long_operation_tests;

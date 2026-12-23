//! Connect, ping, the catalogue views and the local profile commands.

use shamir_types::core::own_frame::on_heap;
use std::io::Write;

use serde_json::{json, Value as Json};

use super::super::grammar::{AuthKind, Mode, Outcome, ProfileCommand, ShellArgs};
use super::super::session::{
    check_secret_conflict, end_session, establish_profile, guarded, with_session, Ctx, Session,
};
use crate::shell::commands::Catalogue;
use crate::shell::connect;
use crate::shell::connect::{Profile, SessionClient};
use crate::shell::output::{self, ShellError};

/// `connect [NAME] [--auth AUTH]`: a new session replaces the old one.
pub(super) fn connect_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    (name, auth): (Option<String>, Option<AuthKind>),
) -> Outcome {
    let auth = auth.unwrap_or(shell.auth);
    // End the old session before any profile, prompt or dial.
    end_session(session, runtime);
    *session = Some(Session {
        auth,
        live: None,
        job_database: None,
        tx: None,
    });
    let outcome = establish_profile(shell, mode, (auth, name.as_deref()), runtime, false, ctx).map(
        |(profile, client)| {
            *session = Some(Session {
                auth,
                live: Some((profile, client)),
                job_database: None,
                tx: None,
            });
            note(shell.verbose, "connected");
            json!({ "connected": true })
        },
    );
    ("connect", None, outcome)
}

pub(super) fn ping_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    let outcome = with_session(shell, mode, session, runtime, false, ctx)
        .and_then(|(_, client)| runtime.block_on(guarded(on_heap(|| ping(client)))));
    (
        "ping",
        Some("Ping"),
        outcome.map(|()| json!({ "ok": true })),
    )
}

/// cancel-safe: NO — the request may already be sent; the caller drops the session.
async fn ping(client: &SessionClient) -> Result<(), ShellError> {
    client.ping().await.map_err(connect::request_error)
}

/// Catalogue command; the `database` floor is validated in [`with_session`].
pub(super) fn catalogue(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    which: Catalogue,
) -> Outcome {
    let (id, op) = (which.id(), Some(which.op()));
    let outcome =
        with_session(shell, mode, session, runtime, true, ctx).and_then(|(profile, client)| {
            let database = profile.database.as_deref().ok_or(ShellError::Usage)?;
            runtime.block_on(guarded(on_heap(|| which.execute(client, database))))
        });
    (id, op, outcome)
}

/// Local profile-directory commands; the pin is never displayed.
pub(super) fn profile_outcome(shell: &ShellArgs, action: ProfileCommand, ctx: &Ctx<'_>) -> Outcome {
    // Local commands never read a secret, but conflicting secret-source
    // selectors are still a typed refusal.
    if let Err(err) = check_secret_conflict(shell) {
        return ("profile", None, Err(err));
    }
    match action {
        ProfileCommand::List => match connect::list() {
            Ok(names) => (
                "profile list",
                None,
                Ok(json!({
                    "profiles": names
                        .iter()
                        .map(|name| json!(output::sanitize(name)))
                        .collect::<Vec<Json>>()
                })),
            ),
            Err(err) => ("profile list", None, Err(err)),
        },
        ProfileCommand::Show { name } => {
            let loaded = ctx.load_profile(&name);
            match loaded {
                Ok(profile) => ("profile show", None, Ok(profile_record(&name, &profile))),
                Err(err) => ("profile show", None, Err(err)),
            }
        }
    }
}

/// Projects one profile to the output schema; the pin is a presence flag.
fn profile_record(name: &str, profile: &Profile) -> Json {
    json!({
        "name": output::sanitize(name),
        "address": output::sanitize(&profile.address),
        "transport": output::sanitize(&profile.transport),
        "username": profile.username.as_deref().map(output::sanitize),
        "database": profile.database.as_deref().map(output::sanitize),
        "kid": profile.kid.as_deref().map(output::sanitize),
        "pin_present": profile.pin.is_some(),
    })
}

/// One verbose informational line on stderr only (never secret material).
fn note(verbose: bool, text: &str) {
    if verbose {
        let mut stderr = std::io::stderr();
        let _ = writeln!(stderr, "{text}");
    }
}

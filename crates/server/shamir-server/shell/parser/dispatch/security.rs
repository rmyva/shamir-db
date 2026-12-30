//! Rights, key, password and session commands.

use super::super::grammar::{Mode, Outcome, ShellArgs};
use super::super::session::{
    guarded, password_input, read_enrollment_credential_source, read_password_change, with_session,
    Ctx, Session,
};
use crate::shell::commands::{AccessCommand, KeyCommand, PasswordChange, SessionCommand};
use crate::shell::output::ShellError;
use shamir_types::core::own_frame::on_heap;

/// Fixed interactive confirmation prompt of every state change (stderr only;
/// never argv-derived).
pub(super) const CONFIRM_PROMPT: &str = "type yes to confirm: ";

/// Key administration commands, delegated to the keys worker
/// (`shell/commands/rights/keys.rs`). Validation runs before any dial or
/// secret read. Enrollment reads the new private key (file or hidden
/// prompt), prints its public fingerprint, and confirms before any request;
/// `revoke` confirms the same way. All of it happens before [`with_session`],
/// so a declined or malformed command never dials.
pub(super) fn keys_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    action: KeyCommand,
) -> Outcome {
    let id = action.id();
    if let Err(err) = action.validate() {
        return (id, None, Err(err));
    }
    let mut credential = None;
    if let KeyCommand::Enroll { key_file, yes, .. } = &action {
        let read = match read_enrollment_credential_source(key_file.as_deref(), shell, mode, ctx) {
            Ok(credential) => credential,
            Err(err) => return (id, None, Err(err)),
        };
        ctx.write_fixed(&format!("fingerprint: {}\n", read.fingerprint_hex()));
        if let Err(err) = ctx.confirm(mode, *yes, CONFIRM_PROMPT) {
            return (id, None, Err(err));
        }
        credential = Some(read);
    } else if action.wants_confirm() {
        if let Err(err) = ctx.confirm(mode, action.yes(), CONFIRM_PROMPT) {
            return (id, None, Err(err));
        }
    }
    let outcome =
        with_session(shell, mode, session, runtime, false, ctx).and_then(|(_, client)| {
            runtime.block_on(guarded(on_heap(|| {
                action.execute(client, credential.as_ref())
            })))
        });
    (id, Some(action.op()), outcome)
}

/// `password change`. The key choice, the password input and the confirmation
/// are settled before any dial or secret read; the two passwords are read
/// after the login, so on stdin they follow the login secret.
pub(super) fn password_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    action: PasswordChange,
) -> Outcome {
    let id = PasswordChange::ID;
    let input = match action
        .choice()
        .and_then(|_| password_input(shell, mode))
        .and_then(|input| {
            ctx.confirm(mode, action.yes, CONFIRM_PROMPT)
                .map(|()| input)
        }) {
        Ok(input) => input,
        Err(err) => return (id, None, Err(err)),
    };
    let outcome =
        with_session(shell, mode, session, runtime, false, ctx).and_then(|(_, client)| {
            let (old_password, new_password) = read_password_change(input, ctx)?;
            runtime.block_on(guarded(on_heap(|| {
                action.execute(client, old_password, new_password)
            })))
        });
    (id, Some(PasswordChange::OP), outcome)
}

/// `logout` and `kick`, validated and confirmed before any dial. After a
/// logout the session has no client, so later commands refuse until `connect`.
pub(super) fn session_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    action: SessionCommand,
) -> Outcome {
    let id = action.id();
    if let Err(err) = action.validate() {
        return (id, None, Err(err));
    }
    if let Err(err) = ctx.confirm(mode, action.yes(), CONFIRM_PROMPT) {
        return (id, None, Err(err));
    }
    if let Err(err) = with_session(shell, mode, session, runtime, false, ctx) {
        return (id, Some(action.op()), Err(err));
    }
    let Some(state) = session.as_mut() else {
        return (id, Some(action.op()), Err(ShellError::Connection));
    };
    let Some((profile, client)) = state.live.take() else {
        return (id, Some(action.op()), Err(ShellError::Connection));
    };
    let outcome = runtime.block_on(guarded(async {
        let (client, outcome) = on_heap(|| action.execute(client)).await;
        Ok((client, outcome))
    }));
    let outcome = outcome.and_then(|(client, outcome)| {
        state.live = client.map(|client| (profile, client));
        outcome
    });
    (id, Some(action.op()), outcome)
}

/// Rights commands (design §4.3), delegated to the access worker
/// (`shell/commands/access.rs`). The auth-kind gate has already run above;
/// the worker's `validate` (the selector parse, MODE and principal-token
/// checks) runs HERE, before any dial or secret read. For the three rights
/// mutations, the `--yes` answer in `yes` is confirmed HERE as well, so an
/// unconfirmed mutation returns BEFORE [`with_session`]: nothing is sent and
/// no request tag is computed. Every rights command carries the profile
/// routing-database floor, which must be present.
pub(super) fn access_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    action: AccessCommand,
    yes: Option<bool>,
) -> Outcome {
    let id = action.id();
    if let Err(err) = action.validate() {
        return (id, None, Err(err));
    }
    if action.wants_confirm() {
        if let Err(err) = ctx.confirm(mode, yes.unwrap_or_default(), CONFIRM_PROMPT) {
            return (id, None, Err(err));
        }
    }
    let routing_db_required = action.requires_routing_db();
    let outcome = with_session(shell, mode, session, runtime, routing_db_required, ctx).and_then(
        |(profile, client)| {
            let routing_db = profile.database.as_deref().ok_or(ShellError::Usage)?;
            runtime.block_on(guarded(on_heap(|| {
                action.execute(client, Some(routing_db))
            })))
        },
    );
    (id, Some(action.op()), outcome)
}

//! The one path of a planned command: confirm, log in, read what the login
//! precedes, run.

use super::super::grammar::{Mode, Outcome, ShellArgs};
use super::super::session::{
    bounded, password_input, read_new_password, with_session, Ctx, Session,
};
use super::security::CONFIRM_PROMPT;
use crate::shell::commands::data::document::read_bounded;
use crate::shell::commands::manage::{resolve_drop, Guard, Plan, Refusal};
use crate::shell::output::{self, ShellError};
use shamir_types::core::own_frame::on_heap;

/// Runs one plan. Everything that can be refused locally is refused before
/// any dial or secret read.
pub(super) fn plan_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    id: &'static str,
    planned: Result<Plan, Refusal>,
) -> Outcome {
    let Plan {
        id,
        op,
        guard,
        needs_db,
        mut work,
    } = match planned {
        Ok(plan) => plan,
        Err(refusal) => return (id, None, Err(report(ctx, refusal))),
    };
    if work.needs_session() && mode == Mode::Batch {
        return (id, None, Err(ShellError::InteractiveOnly));
    }
    let password = if work.wants_new_password() {
        match password_input(shell, mode) {
            Ok(input) => Some(input),
            Err(err) => return (id, None, Err(err)),
        }
    } else {
        None
    };
    let exact_drop_confirmation =
        mode == Mode::Interactive && matches!(&guard, Guard::UserDrop { yes: false, .. });
    if !exact_drop_confirmation {
        if let Err(err) = answer(mode, &guard, ctx) {
            return (id, None, Err(err));
        }
    }
    if let Err(err) = with_session(shell, mode, session, runtime, needs_db, ctx) {
        return (id, Some(op), Err(err));
    }
    if exact_drop_confirmation {
        let Some((profile, client)) = session.as_ref().and_then(|state| state.live.as_ref()) else {
            return (id, Some(op), Err(ShellError::Connection));
        };
        let (requested, if_exists) = match &guard {
            Guard::UserDrop {
                requested,
                if_exists,
                ..
            } => (requested.clone(), *if_exists),
            _ => return (id, Some(op), Err(ShellError::Server)),
        };
        let Some(db) = profile.database.as_deref() else {
            return (id, Some(op), Err(ShellError::Usage));
        };
        let stored = match runtime.block_on(bounded(false, resolve_drop(client, db, &requested))) {
            Ok(Some(stored)) => {
                let prompt = if stored == requested {
                    format!(
                        "this destroys stored account {}; type the exact stored spelling to confirm: ",
                        output::sanitize(&stored),
                    )
                } else {
                    format!(
                        "requested spelling {} resolves to stored spelling {}; type the exact stored spelling to confirm: ",
                        output::sanitize(&requested),
                        output::sanitize(&stored),
                    )
                };
                ctx.write_fixed(&prompt);
                if let Err(err) = ctx.confirm_stored_name(&stored) {
                    return (id, Some(op), Err(err));
                }
                Some(stored)
            }
            Ok(None) if if_exists => {
                let shown = output::sanitize(&requested);
                ctx.write_fixed(&format!(
                    "no stored account matched; type {shown} to confirm the server-side if-exists drop: "
                ));
                if let Err(err) = ctx.confirm_stored_name(&requested) {
                    return (id, Some(op), Err(err));
                }
                // Do not claim the account was absent without the operation's
                // authoritative reply; retain the original if-exists request.
                None
            }
            Ok(None) => return (id, Some(op), Err(ShellError::NotFound)),
            Err(err) => return (id, Some(op), Err(err)),
        };
        if let Some(stored) = stored {
            if !work.set_drop_user_name(stored.clone())
                || work.drop_user_name() != Some(stored.as_str())
            {
                return (id, Some(op), Err(ShellError::Server));
            }
        }
    }
    if let Some(input) = password {
        match read_new_password(input, ctx) {
            Ok(new) => work.set_password(new),
            Err(err) => return (id, Some(op), Err(err)),
        }
    }
    if work.awaits_document() {
        let loaded = read_bounded(&mut *ctx.input).and_then(|bytes| work.load_document(&bytes));
        if let Err(refusal) = loaded {
            return (id, Some(op), Err(report(ctx, refusal)));
        }
    }
    let Some(state) = session.as_mut() else {
        return (id, Some(op), Err(ShellError::Connection));
    };
    let mut tx = state.tx.take();
    let long = work.is_long();
    let outcome = match state.live.as_ref() {
        Some((profile, client)) => runtime.block_on(bounded(
            long,
            on_heap(|| work.run(client, profile.database.as_deref(), &mut tx)),
        )),
        None => Err(ShellError::Connection),
    };
    state.tx = tx;
    (id, Some(op), outcome)
}

/// The confirmation of a change; a destructive one says what is lost before
/// it asks.
fn answer(mode: Mode, guard: &Guard, ctx: &mut Ctx<'_>) -> Result<(), ShellError> {
    match guard {
        Guard::Read => Ok(()),
        Guard::Change { yes } => ctx.confirm(mode, *yes, CONFIRM_PROMPT),
        Guard::Destroy { yes, loss } => {
            if !*yes {
                ctx.write_fixed(&format!("this destroys {}\n", output::sanitize(loss)));
            }
            ctx.confirm(mode, *yes, CONFIRM_PROMPT)
        }
        Guard::UserDrop { yes: true, .. } => Ok(()),
        // Interactively `plan_outcome` asks for the stored name instead.
        Guard::UserDrop { requested, .. } => {
            ctx.write_fixed(&format!(
                "this destroys the account {}: its password, login keys and role grants; it can \
                 no longer log in\n",
                output::sanitize(requested),
            ));
            Err(ShellError::ConfirmationRequired)
        }
    }
}

fn report(ctx: &mut Ctx<'_>, refusal: Refusal) -> ShellError {
    if let Some(detail) = refusal.detail {
        ctx.write_fixed(&format!("reason: {}\n", output::sanitize(&detail)));
    }
    refusal.error
}

#[cfg(test)]
#[path = "../../tests/commands/maintenance/plan_confirmation_tests.rs"]
mod plan_confirmation_tests;

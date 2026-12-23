//! The one path of a planned command: confirm, log in, read what the login
//! precedes, run.

use super::super::grammar::{Mode, Outcome, ShellArgs};
use super::super::session::{
    bounded, password_input, read_new_password, with_session, Ctx, Session,
};
use super::security::CONFIRM_PROMPT;
use crate::shell::commands::data::document::read_bounded;
use crate::shell::commands::manage::{Guard, Plan, Refusal};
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
    if let Err(err) = answer(mode, guard, ctx) {
        return (id, None, Err(err));
    }
    if let Err(err) = with_session(shell, mode, session, runtime, needs_db, ctx) {
        return (id, Some(op), Err(err));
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
fn answer(mode: Mode, guard: Guard, ctx: &mut Ctx<'_>) -> Result<(), ShellError> {
    match guard {
        Guard::Read => Ok(()),
        Guard::Change { yes } => ctx.confirm(mode, yes, CONFIRM_PROMPT),
        Guard::Destroy { yes, loss } => {
            if !yes {
                ctx.write_fixed(&format!("this destroys {}\n", output::sanitize(&loss)));
            }
            ctx.confirm(mode, yes, CONFIRM_PROMPT)
        }
    }
}

fn report(ctx: &mut Ctx<'_>, refusal: Refusal) -> ShellError {
    if let Some(detail) = refusal.detail {
        ctx.write_fixed(&format!("reason: {}\n", output::sanitize(&detail)));
    }
    refusal.error
}

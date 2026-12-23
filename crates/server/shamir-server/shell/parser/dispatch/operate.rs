//! State, REST, activity, maintenance and job commands.

use super::super::grammar::{Mode, Outcome, ShellArgs};
use super::super::session::{guarded, with_session, Ctx, Session};
use super::security::CONFIRM_PROMPT;
use crate::shell::commands::{
    ActivityCommand, JobsCommand, MaintenanceCommand, RestCommand, StateCommand,
};
use crate::shell::output::ShellError;
use shamir_types::core::own_frame::on_heap;

/// State and narrow-data commands (design §§4.2, §4.4), delegated to the
/// state worker (`shell/commands/state.rs`). The auth-kind gate has already
/// run above; the worker's `validate` (the Base58 KEY check) runs HERE,
/// before any dial or secret read. Only `replication subscriptions` carries
/// the profile routing-database floor; `data *` name their database
/// explicitly and `status`/`version show` are server-wide.
pub(super) fn state_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    id: &'static str,
    action: StateCommand,
) -> Outcome {
    if let Err(err) = action.validate() {
        return (id, None, Err(err));
    }
    let routing_db_required = action.requires_routing_db();
    let outcome = with_session(shell, mode, session, runtime, routing_db_required, ctx).and_then(
        |(profile, client)| {
            let routing_db = profile.database.as_deref();
            runtime.block_on(guarded(on_heap(|| action.execute(client, routing_db))))
        },
    );
    (id, Some(action.op()), outcome)
}

/// REST session commands, delegated to the REST worker
/// (`shell/commands/state/rest.rs`); the authority is checked before any dial.
pub(super) fn rest_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    action: RestCommand,
) -> Outcome {
    let id = action.id();
    if let Err(err) = action.validate() {
        return (id, None, Err(err));
    }
    let outcome = with_session(shell, mode, session, runtime, false, ctx)
        .and_then(|(_, client)| runtime.block_on(guarded(on_heap(|| action.execute(client)))));
    (id, Some(action.op()), outcome)
}

/// Activity commands (design §4.5), delegated to the activity worker
/// (`shell/commands/activity.rs`). The auth-kind gate has already run
/// above; the activity commands are SCRAM only. The worker's `validate`
/// (the `--limit` and request-id checks) runs HERE, before any dial, and so
/// does the `activity cancel` confirmation: a batch-mode refusal without
/// `--yes` is the typed `ConfirmationRequired` refusal and returns BEFORE
/// [`with_session`], so no request is sent at all.
pub(super) fn activity_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    action: ActivityCommand,
) -> Outcome {
    let id = action.id();
    if let Err(err) = action.validate() {
        return (id, None, Err(err));
    }
    if action.wants_confirm() {
        if let Err(err) = ctx.confirm(mode, action.yes(), CONFIRM_PROMPT) {
            return (id, None, Err(err));
        }
    }
    let routing_db_required = action.requires_routing_db();
    let outcome = with_session(shell, mode, session, runtime, routing_db_required, ctx).and_then(
        |(profile, client)| {
            let routing_db = profile.database.as_deref().ok_or(ShellError::Usage)?;
            runtime.block_on(guarded(on_heap(|| action.execute(client, routing_db))))
        },
    );
    (id, Some(action.op()), outcome)
}

/// The maintenance commands (design §§4.7–4.10), validated and confirmed
/// before any dial, with the explained or unsupported ones answered locally.
pub(super) fn maintenance_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    id: &'static str,
    action: MaintenanceCommand,
) -> Outcome {
    if let Err(err) = action.validate() {
        return (id, None, Err(err));
    }
    if let Some(local) = action.local() {
        return (id, None, local);
    }
    if action.wants_confirm() {
        if let Err(err) = ctx.confirm(mode, action.yes(), CONFIRM_PROMPT) {
            return (id, None, Err(err));
        }
    }
    let routing_db_required = action.requires_routing_db();
    let outcome = with_session(shell, mode, session, runtime, routing_db_required, ctx).and_then(
        |(profile, client)| {
            let routing_db = profile.database.as_deref();
            if routing_db_required && routing_db.is_none() {
                return Err(ShellError::Usage);
            }
            runtime.block_on(guarded(on_heap(|| action.execute(client, routing_db))))
        },
    );
    (id, action.op(), outcome)
}

pub(super) fn jobs_outcome(
    shell: &ShellArgs,
    mode: Mode,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
    action: JobsCommand,
) -> Outcome {
    let id = action.id();
    if mode == Mode::Batch
        && matches!(
            &action,
            JobsCommand::ExportStatus | JobsCommand::ExportCancel { .. }
        )
    {
        return (id, None, Err(ShellError::ExportSessionOnly));
    }
    if action.wants_confirm() {
        if let Err(err) = ctx.confirm(mode, action.yes(), CONFIRM_PROMPT) {
            return (id, Some(action.op()), Err(err));
        }
    }
    // Owned clone: `with_session` needs `&mut session` below.
    let job_database = session
        .as_ref()
        .and_then(|state| state.job_database.clone());
    let routing_db_required = action.requires_routing_db();
    let outcome = with_session(shell, mode, session, runtime, routing_db_required, ctx).and_then(
        |(profile, client)| {
            runtime.block_on(guarded(on_heap(|| {
                action.execute(
                    client,
                    job_database.as_deref(),
                    profile.database.as_deref(),
                    mode == Mode::Batch,
                )
            })))
        },
    );
    // An interactive start RECORDS the database of the job this session
    // started; its later status/cancel address that database
    // (`jobs.rs::status_envelope`).
    if let (JobsCommand::ExportStart { database, .. }, Mode::Interactive, Ok(_)) =
        (&action, mode, &outcome)
    {
        if let Some(state) = session.as_mut() {
            state.job_database = Some(database.clone());
        }
    }
    (id, Some(action.op()), outcome)
}

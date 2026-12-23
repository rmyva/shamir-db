//! State command module manifest — re-exports only; the command plumbing
//! lives in [`command`], the strict `replication subscriptions` field
//! projection in [`projection`] and the REST session commands in [`rest`].

mod command;
mod projection;
mod rest;

pub(in crate::shell) use command::StateCommand;
pub(in crate::shell) use rest::RestCommand;

#[cfg(test)]
pub(in crate::shell) use command::{
    head_error, head_tail, head_tail_with_now, project_count, project_head,
};
#[cfg(test)]
pub(in crate::shell) use projection::{is_optional_version, project_subscriptions};

#[cfg(test)]
#[path = "../../tests/commands/state_projection_tests.rs"]
mod state_projection_tests;

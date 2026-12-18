//! State command module manifest — re-exports only; the command plumbing
//! lives in [`command`] and the strict `replication subscriptions` field
//! projection in [`projection`].

mod command;
mod projection;

pub(in crate::shell) use command::StateCommand;

#[cfg(test)]
pub(in crate::shell) use command::{
    head_error, head_tail, head_tail_with_now, project_count, project_head,
};
#[cfg(test)]
pub(in crate::shell) use projection::{is_optional_version, project_subscriptions};

#[cfg(test)]
#[path = "../../tests/commands/state_projection_tests.rs"]
mod state_projection_tests;

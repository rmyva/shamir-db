//! Per-command dispatch (design §§4.1, §5), split by topic: the routing of
//! one parsed command and the outcome of each family. No argv handling here.

mod local;
mod operate;
mod plan;
mod route;
mod security;

pub(super) use route::dispatch;

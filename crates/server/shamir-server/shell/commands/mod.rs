//! Shell command modules.
//!
//! `views/` carries the catalogue, activity and job commands and the reads of
//! the server itself, `state/` the state and narrow data views, `rights/` the
//! rights, key and session commands, `maintenance/` the maintenance commands,
//! `manage/` the administrative changes and `data/` the document commands.
//! Declarations and re-exports ONLY in this file.

#[path = "rights/access.rs"]
pub(in crate::shell) mod access;
#[path = "views/activity.rs"]
pub(in crate::shell) mod activity;
#[path = "views/catalogue.rs"]
pub(in crate::shell) mod catalogue;
pub(in crate::shell) mod data;
#[path = "views/jobs.rs"]
pub(in crate::shell) mod jobs;
#[path = "rights/keys.rs"]
pub(in crate::shell) mod keys;
pub(in crate::shell) mod maintenance;
pub(in crate::shell) mod manage;
#[path = "views/observe/mod.rs"]
pub(in crate::shell) mod observe;
#[path = "rights/password.rs"]
pub(in crate::shell) mod password;
#[path = "rights/selector.rs"]
pub(in crate::shell) mod selector;
#[path = "rights/session.rs"]
pub(in crate::shell) mod session;
pub(in crate::shell) mod state;

pub(in crate::shell) use access::AccessCommand;
pub(in crate::shell) use activity::ActivityCommand;
pub(in crate::shell) use catalogue::Catalogue;
pub(in crate::shell) use jobs::JobsCommand;
pub(in crate::shell) use keys::KeyCommand;
pub(in crate::shell) use maintenance::MaintenanceCommand;
pub(in crate::shell) use observe::{AuditCli, LogCli, MetricsCli};
pub(in crate::shell) use password::PasswordChange;
pub(in crate::shell) use session::SessionCommand;
pub(in crate::shell) use state::{RestCommand, StateCommand};

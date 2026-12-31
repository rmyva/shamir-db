//! What the server says about itself: its log, its audit log and its metrics.
//! The server answers a superuser only. Re-exports only.

mod audit;
mod log;
mod metrics;
mod work;

pub(in crate::shell) use audit::AuditCli;
pub(in crate::shell) use log::LogCli;
pub(in crate::shell) use metrics::MetricsCli;
pub(in crate::shell) use work::ObserveWork;

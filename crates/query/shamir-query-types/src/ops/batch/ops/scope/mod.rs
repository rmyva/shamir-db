//! Walks over operations' expression trees: which repositories a request's
//! operations address, send field ids of and get replies keyed by field ids
//! from, and where they read the subscription event. Re-exports only.

mod absent;
mod event;
mod field_usage;
mod repos;

pub use absent::subscription_reserved_field;
pub use event::{
    bind_event_call, bind_event_sub_batch, data_reads_event, filter_reads_batch, reads_event,
    EventValues,
};
pub use repos::{addressed_repos, field_id_op, field_id_repos, keyed_reply_repos};

//! The confirmation of destructive operations.

mod tags;
mod unconfirmed;

pub(in crate::engine::server::jack) use tags::confirm;
pub(in crate::engine::server::jack) use unconfirmed::Unconfirmed;

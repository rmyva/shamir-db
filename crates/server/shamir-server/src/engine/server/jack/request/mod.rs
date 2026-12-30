//! From the named text to the handler of every transport, and back.

mod confirm;
mod dictionaries;
mod dispatcher;
mod flow;
mod kinds;
mod off_worker;

#[cfg(test)]
pub(in crate::engine::server::jack) use confirm::confirm;
pub(in crate::engine::server::jack) use dispatcher::RequestDispatcher;
pub(in crate::engine::server::jack) use flow::{FlowLimits, RequestFlow};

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
#[cfg(test)]
pub(in crate::engine::server::jack) use flow::Call;
pub(in crate::engine::server::jack) use flow::{FlowLimits, RequestFlow};
#[cfg(test)]
pub(in crate::engine::server::jack) use kinds::{left_when_ended, may_repeat};

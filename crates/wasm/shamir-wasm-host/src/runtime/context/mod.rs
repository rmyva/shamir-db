mod call_gate;
mod core;
mod globals;
mod guest_value;
mod memory_budget;

pub use call_gate::CallLimits;
pub(crate) use call_gate::{busy, CallClass, CallGate};
pub(crate) use guest_value::{check_guest_payload, decode_guest_value};
#[cfg(test)]
pub(crate) use guest_value::{MAX_GUEST_ELEMENTS, MAX_GUEST_NESTING};
pub(crate) use memory_budget::InstanceLimits;

pub use core::{BatchContext, FnBatch, FnCtx};
pub use globals::{GlobalVars, GlobalsQuota, GlobalsQuotaError};

#[cfg(test)]
pub(crate) use globals::AdmitProbe;

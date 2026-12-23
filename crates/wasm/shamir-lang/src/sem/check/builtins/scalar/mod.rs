//! Qualified `folder::name` funclib builtins: the checked-in signature
//! table, the per-name ledger and the call checks.

mod check;
mod ledger;
mod signature;

pub(in crate::sem::check) use check::{check_scalar_call, reject_scalar_value, resolve_scalar};
pub use ledger::{ScalarLedgerGroup, ScalarStatus, SCALAR_LEDGER};
pub use signature::{ScalarSignature, ScalarType, SCALAR_SIGNATURES};

#[cfg(test)]
mod tests;

mod check;
mod effects;
mod flow;
mod tables;
mod types;

pub(crate) use check::check_scoped_with_catalog;
pub use check::{check, check_scoped, check_with_recursion};
pub use check::{
    ScalarLedgerGroup, ScalarSignature, ScalarStatus, ScalarType, SCALAR_LEDGER, SCALAR_SIGNATURES,
};
pub use effects::{BuiltinCategory, BuiltinId, Capability, EffectSet};
pub use tables::{
    Callee, ResolvedCall, ResolvedTarget, TypedFunction, TypedLocal, TypedModule, TypedParameter,
};
pub(crate) use tables::{ReferenceKind, ReferenceMarker};
pub use types::{RecordShape, TypeData, TypeId, TypeInterner};

#[cfg(test)]
pub(crate) mod tests;

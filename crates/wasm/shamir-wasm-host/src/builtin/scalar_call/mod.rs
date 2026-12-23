//! Host side of the `scalar_call` import: its own allowlist over
//! `static_builtin()`, a strict argument reader and the checked dispatch.
//! Nothing here trusts what the compiler did.

mod allowlist;
mod args;
mod dispatch;
mod numeric;

#[cfg(test)]
pub(crate) use allowlist::{ScalarKind, ALLOWED_SCALARS, MAX_ITEMS};
pub(crate) use dispatch::{
    prepare_scalar, scalar_input_fuel, MAX_SCALAR_ARG_BYTES, MAX_SCALAR_NAME_BYTES,
};

#[cfg(test)]
mod tests;

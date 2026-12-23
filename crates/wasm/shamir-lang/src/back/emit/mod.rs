mod core;

mod scalar;
mod support;
#[cfg(test)]
mod tests;

pub use core::helpers::HelperOrderError;
pub(crate) use core::module::emit_compiled_module;
#[cfg(feature = "testsupport")]
pub(crate) use core::module::emit_runtime_module_with_key_mode;
pub use core::module::{emit_runtime_module, EmitError};

pub(crate) mod batch;
mod emit;
pub(crate) mod ir;
pub(crate) mod lower;
pub mod runtime;
mod stack;

pub use emit::emit_runtime_module;
#[cfg(feature = "testsupport")]
pub(crate) use emit::emit_runtime_module_with_key_mode;
pub(crate) use emit::{emit_compiled_module, EmitError};
pub use runtime::RuntimeError;

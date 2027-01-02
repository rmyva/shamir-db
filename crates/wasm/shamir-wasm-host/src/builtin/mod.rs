mod argon2id;
mod meta;
mod scalar;
pub(crate) mod scalar_call;

pub use argon2id::Argon2idFunction;
#[cfg(test)]
pub(crate) use argon2id::{call_argon2id_with, map_argon2_join_error, wait_for_pending_waiters};
pub use meta::{CreateFunctionOptions, FunctionMeta, Security, Visibility};
pub use scalar::{builtin_aggs, builtin_scalars};

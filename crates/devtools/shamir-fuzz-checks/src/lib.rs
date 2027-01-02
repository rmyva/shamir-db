//! One `check(&[u8])` per fuzz target: it panics when a property of the parser
//! does not hold, and returns whether the parser accepted the input, so that
//! the seed tests can tell a corpus that reaches the parser from noise.
//! Test-only: `tools/fuzz` and this crate's tests are the only callers.

pub mod data;
pub mod decode;
pub mod named;
pub mod transport;
pub mod wasm;

#[cfg(test)]
mod tests;

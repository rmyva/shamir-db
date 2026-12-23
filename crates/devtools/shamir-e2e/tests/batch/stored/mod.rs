//! Stored functions and validators over a real server: artifacts (WASM bytes,
//! `shamir` source) travel on the numeric wire as opaque text values.

mod fixture;
mod migration;
mod refusals;
mod shamir_function;
mod validator;
mod wasm_function;

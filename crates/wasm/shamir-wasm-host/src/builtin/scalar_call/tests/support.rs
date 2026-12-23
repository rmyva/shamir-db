//! Hand-written guests that call `scalar_call` with arbitrary values.

use std::fmt::Write;
use std::sync::Arc;

use shamir_types::types::value::QueryValue;

use crate::{
    FnBatch, FnCtx, FunctionError, Params, ShamirFunction, WasmEngine, WasmFunction, WasmLimits,
};

/// Where `guest` places the name and the argument blob.
pub(super) const NAME_AT: i32 = 64;
pub(super) const ARGS_AT: i32 = 1024;

/// WAT string escapes of arbitrary bytes.
pub(super) fn wat_bytes(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut escaped, byte| {
        let _ = write!(escaped, "\\{byte:02x}");
        escaped
    })
}

/// A module whose `shamir_call` runs `setup`, then returns `scalar_call` of
/// exactly the four given values. The allocator always answers `alloc_at`.
pub(super) fn module(pages: u32, alloc_at: u32, data: &str, setup: &str, call: [i32; 4]) -> String {
    let [name_ptr, name_len, args_ptr, args_len] = call;
    format!(
        r#"(module
  (import "shamir_host" "scalar_call" (func $scalar (param i32 i32 i32 i32) (result i64)))
  (memory (export "memory") {pages})
  {data}
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const {alloc_at}))
  (func (export "shamir_call") (param i32 i32) (result i64)
    {setup}
    (call $scalar
      (i32.const {name_ptr}) (i32.const {name_len})
      (i32.const {args_ptr}) (i32.const {args_len}))))"#
    )
}

/// The data segments of a name and an argument blob.
pub(super) fn data(name: &[u8], args: &[u8]) -> String {
    format!(
        "(data (i32.const {NAME_AT}) \"{}\") (data (i32.const {ARGS_AT}) \"{}\")",
        wat_bytes(name),
        wat_bytes(args)
    )
}

/// A two-page guest passing `name` and `args` with their true extents.
pub(super) fn guest(name: &[u8], args: &[u8]) -> String {
    let call = [NAME_AT, name.len() as i32, ARGS_AT, args.len() as i32];
    module(2, 65_536, &data(name, args), "", call)
}

pub(super) async fn run(wat: &str, limits: WasmLimits) -> Result<QueryValue, FunctionError> {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let function = WasmFunction::from_wat(engine, wat, limits).expect("module loads");
    function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
        .await
}

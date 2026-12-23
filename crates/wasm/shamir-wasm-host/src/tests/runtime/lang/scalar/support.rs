//! What the string and list tests share: a seeded generator and the harness
//! that compiles a source and calls it.

use std::sync::Arc;

use shamir_lang::{compile, CompileOptions};
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::{FnBatch, FnCtx, FunctionError, Params, ShamirFunction};
use crate::{WasmEngine, WasmFunction, WasmLimits};

/// Deterministic xorshift64*.
pub(super) struct Prng(pub(super) u64);

impl Prng {
    pub(super) fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % bound
    }
}

pub(super) fn load_with(source: &str, limits: WasmLimits) -> WasmFunction {
    let module = compile(source, &CompileOptions::default())
        .unwrap_or_else(|error| panic!("{source}: {error:?}"));
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    WasmFunction::from_binary(engine, &module.wasm, limits).expect("module loads")
}

pub(super) fn load(source: &str) -> WasmFunction {
    load_with(source, WasmLimits::default())
}

pub(super) async fn call(
    function: &WasmFunction,
    args: &[(&str, QueryValue)],
) -> Result<QueryValue, FunctionError> {
    let params: TMap<String, QueryValue> = args
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::from_map(params))
        .await
}

pub(super) async fn answer(function: &WasmFunction, args: &[(&str, QueryValue)]) -> QueryValue {
    call(function, args)
        .await
        .unwrap_or_else(|error| panic!("{error}"))
}

pub(super) async fn assert_compute(
    function: &WasmFunction,
    args: &[(&str, QueryValue)],
    marker: &str,
) {
    let error = call(function, args).await.expect_err("must raise");
    assert!(
        matches!(&error, FunctionError::Compute(message)
            if message.contains(&format!("guest invalid argument: {marker}"))),
        "expected {marker}, got {error}"
    );
}

pub(super) fn text(value: &str) -> QueryValue {
    QueryValue::Str(value.to_string())
}

pub(super) fn int(value: i64) -> QueryValue {
    QueryValue::Int(value)
}

pub(super) fn list(items: impl IntoIterator<Item = QueryValue>) -> QueryValue {
    QueryValue::List(items.into_iter().collect())
}

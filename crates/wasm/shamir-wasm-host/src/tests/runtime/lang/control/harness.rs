//! Compile, admit and call one scalar `shamir` module on a shared engine.

use crate::{
    AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, TierMode, WasmEngine,
    WasmFunction, WasmLimits,
};
use shamir_lang::{compile, CompileOptions};
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

pub(super) async fn load(engine: &Arc<WasmEngine>, source: &str) -> Result<WasmFunction, String> {
    let module = compile(source, &CompileOptions::default())
        .map_err(|error| format!("compile: {error:?}"))?;
    let (function, _report) = WasmFunction::from_binary_admitted_blocking(
        engine.clone(),
        &module.wasm,
        WasmLimits::default(),
        TierMode::Auto,
        AdmissionPolicy::Load,
    )
    .await
    .map_err(|error| format!("load: {error}"))?;
    Ok(function)
}

/// Calls the entry `probe(a: bool, b: bool, n: i64)`.
pub(super) async fn call(
    function: &WasmFunction,
    a: bool,
    b: bool,
    n: i64,
) -> Result<QueryValue, FunctionError> {
    let map: TMap<String, QueryValue> = [
        ("a".to_string(), QueryValue::Bool(a)),
        ("b".to_string(), QueryValue::Bool(b)),
        ("n".to_string(), QueryValue::Int(n)),
    ]
    .into_iter()
    .collect();
    function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::from_map(map))
        .await
}

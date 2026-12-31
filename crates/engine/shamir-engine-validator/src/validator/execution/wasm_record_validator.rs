//! WASM adapter for [`RecordValidator`].
//!
//! [`WasmRecordValidator`] wraps an existing [`ShamirFunction`] (a compiled
//! WASM module) and implements the narrow [`RecordValidator`] interface.
//!
//! The adapter materialises `&dyn RecordFields` into a `QueryValue` map
//! internally — de-interning and msgpack packing happen here, at the ABI
//! boundary, and are paid **only** by WASM validators.  Native/declarative
//! validators never pay this cost.
//!
//! Guest ABI is unchanged: the WASM guest still receives
//! `Params { "record": QueryValue, "old_record": QueryValue }` packed into
//! msgpack linear memory (see `wasm_function.rs:302`).

use std::sync::Arc;

use async_trait::async_trait;
use shamir_query_types::wire::WireFaultCode;
use shamir_types::core::bounded_text::log_text;
use shamir_types::types::value::QueryValue;
use shamir_wasm_host::{FnBatch, FnCtx, FunctionError, Params, ShamirFunction};

use crate::validator::{
    decode_validation_result,
    record_fields::RecordFields,
    record_validator::{RecordValidator, ValidatorCtx},
    Validation,
};

/// WASM-backed [`RecordValidator`].
///
/// Wraps a compiled [`ShamirFunction`] (WASM module) and bridges from the
/// `&dyn RecordFields` interface to the `ShamirFunction::call` ABI.
///
/// The de-intern + msgpack cost is localised here — only WASM validators pay
/// it.
pub struct WasmRecordValidator {
    function: Arc<dyn ShamirFunction>,
}

impl WasmRecordValidator {
    /// Wrap a compiled WASM function as a validator.
    pub fn new(function: Arc<dyn ShamirFunction>) -> Self {
        Self { function }
    }
}

#[async_trait]
impl RecordValidator for WasmRecordValidator {
    async fn validate(
        &self,
        new: Option<&dyn RecordFields>,
        old: Option<&dyn RecordFields>,
        ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        // 1. Build FnCtx with the actor from ValidatorCtx.
        let fn_ctx = FnCtx::new().with_actor(ctx.actor.clone()).as_validator();
        let batch = FnBatch::new();

        // 2. Materialise the records into QueryValue (de-intern happens here;
        //    only WASM pays this cost).
        let qv_new = match new.map(|f| f.to_query_value()).transpose() {
            Ok(qv) => qv.unwrap_or(QueryValue::Null),
            // Materialisation failure — typed numeric code only (§15).
            Err(_) => return wasm_invocation_error(WireFaultCode::Validation),
        };
        let qv_old = match old.map(|f| f.to_query_value()).transpose() {
            Ok(qv) => qv.unwrap_or(QueryValue::Null),
            Err(_) => return wasm_invocation_error(WireFaultCode::Validation),
        };

        // 3. Build Params — mirrors table_manager_validators.rs:245-255.
        let mut params = Params::new();
        params.set("record", qv_new);
        params.set("old_record", qv_old);

        // 4. Invoke the WASM guest.
        let result = match self.function.call(&fn_ctx, &batch, &params).await {
            Ok(v) => v,
            Err(FunctionError::Busy(_)) => {
                return wasm_invocation_error(WireFaultCode::ServerBusy);
            }
            Err(e) => {
                // Invocation failure — surface as a stop-rejection with a
                // numeric code so `run_validators_loop` can detect it.
                log::warn!("validator guest invocation failed: {}", log_text(&e));
                return wasm_invocation_error(WireFaultCode::Validation);
            }
        };

        // 5. Decode the guest's return value. Guest field names resolve
        // through the repo interner (ctx.resolve_field); known guest code
        // spellings ("unique_violation" / "fk_violation") map back to their
        // typed codes, everything else folds to the fixed Validation code
        // (§13/§15 — no stringified or hashed guest codes).
        match decode_validation_result(&result, ctx.repo, &|name| ctx.resolve_field(name)) {
            Ok(outcome) => Validation {
                errors: outcome.errors,
                stop: outcome.stop,
            },
            // Unknown guest field names and malformed answers fail closed
            // with a code — never an echo of the guest's names or text.
            Err(crate::validator::ValidatorDecodeError::UnresolvedField) => {
                wasm_invocation_error(shamir_query_types::wire::WireFaultCode::UnknownFieldId)
            }
            Err(e) => {
                log::warn!("validator guest return undecodable: {}", log_text(&e));
                wasm_invocation_error(shamir_query_types::wire::WireFaultCode::Validation)
            }
        }
    }
}

/// Sentinel repo scope marking a bridge-synthesized invocation-failure fault
/// so the engine's validator loop can tell it apart from a genuine
/// record-level guest fault (which is never repo-stamped without a path).
pub const INVOCATION_FAULT_REPO: u64 = u64::MAX;

/// Stop-rejection fault for invocation failures — a fixed numeric code only.
/// The engine-side reason stays in structured logs and
/// `ValidatorFailure::Invocation`, never in the typed fault (§15).
fn wasm_invocation_error(code: shamir_query_types::wire::WireFaultCode) -> Validation {
    let mut fault = shamir_query_types::wire::WireFault::code(code);
    fault.repo = Some(INVOCATION_FAULT_REPO);
    let mut v = Validation::default();
    v.errors
        .push(shamir_query_types::validator::ValidationError(fault));
    v.stop = true;
    v
}

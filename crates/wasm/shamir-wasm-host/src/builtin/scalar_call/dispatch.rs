use shamir_types::types::value::QueryValue;

use super::allowlist::{allowed, AllowedScalar, ScalarKind, MAX_ITEMS, MAX_RESULT_BYTES};
use super::args::decode_args;
use super::numeric::narrow;
use crate::builtin::builtin_scalars;
use crate::runtime::error::FunctionError;

/// Longest accepted function name.
pub(crate) const MAX_SCALAR_NAME_BYTES: usize = 64;
/// Longest accepted argument blob, the guest's argument buffer size.
pub(crate) const MAX_SCALAR_ARG_BYTES: usize = 1 << 20;
/// Fixed fuel of one call; each argument and result byte adds one unit.
const SCALAR_BASE_FUEL: u64 = 100;

/// Fuel charged before the arguments are read.
pub(crate) fn scalar_input_fuel(args_len: usize) -> u64 {
    SCALAR_BASE_FUEL.saturating_add(args_len as u64)
}

/// A call that passed the allowlist, arity and type checks but has not run.
pub(crate) struct PreparedScalar {
    entry: &'static AllowedScalar,
    args: Vec<QueryValue>,
    output_fuel: u64,
}

/// A refusal in the form of a guest kind-2 error.
fn refusal(name: &str, code: &str) -> FunctionError {
    FunctionError::Compute(format!("guest invalid argument: {name}: {code}"))
}

/// Checks the name and arguments of one call without running it.
pub(crate) fn prepare_scalar(name: &[u8], args: &[u8]) -> Result<PreparedScalar, FunctionError> {
    let entry = allowed(name).ok_or_else(|| refusal("scalar_call", "unknown_function"))?;
    let registered = builtin_scalars()
        .get(entry.name)
        .filter(|function| function.pure && function.deterministic)
        .ok_or_else(|| refusal(entry.name, "unknown_function"))?;
    let args = decode_args(args, entry.params, entry.variadic)
        .map_err(|code| refusal(entry.name, code))?;
    if args.len() < registered.min_args || registered.max_args.is_some_and(|max| args.len() > max) {
        return Err(refusal(entry.name, "arity"));
    }
    let output_fuel =
        (entry.output_bound)(&args).ok_or_else(|| refusal(entry.name, "out_of_range"))?;
    Ok(PreparedScalar {
        entry,
        args,
        output_fuel,
    })
}

impl PreparedScalar {
    /// Fuel to charge before [`PreparedScalar::run`].
    pub(crate) fn output_fuel(&self) -> u64 {
        self.output_fuel
    }

    /// Runs the registry function and encodes its checked result.
    pub(crate) fn run(self) -> Result<Vec<u8>, FunctionError> {
        let name = self.entry.name;
        let value = builtin_scalars()
            .call(name, &self.args)
            .map_err(|error| refusal(name, &error.code))?;
        let value = narrow(self.entry.result, value).map_err(|code| refusal(name, code))?;
        match (self.entry.result, &value) {
            (ScalarKind::Str, QueryValue::Str(text)) => {
                if text.len() as u64 > MAX_RESULT_BYTES {
                    return Err(refusal(name, "out_of_range"));
                }
            }
            (ScalarKind::Int, QueryValue::Int(_))
            | (ScalarKind::Bool, QueryValue::Bool(_))
            | (ScalarKind::Float, QueryValue::F64(_)) => {}
            // `min`, `max` and `clamp` answer with one of their arguments
            (ScalarKind::Num, QueryValue::Int(_))
                if matches!(self.args.first(), Some(QueryValue::Int(_))) => {}
            (ScalarKind::Num, QueryValue::F64(_))
                if matches!(self.args.first(), Some(QueryValue::F64(_))) => {}
            // the bound already refused a longer list
            (ScalarKind::StrList, QueryValue::List(items))
                if items.len() as u64 <= MAX_ITEMS
                    && items.iter().all(|item| matches!(item, QueryValue::Str(_))) => {}
            _ => return Err(refusal(name, "type_mismatch")),
        }
        value
            .to_bytes()
            .map(|bytes| bytes.to_vec())
            .map_err(|error| {
                FunctionError::Compute(format!("scalar_call: result encode error: {error}"))
            })
    }
}

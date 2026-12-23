//! The language form of the decimal results of the `math` builtins.

use shamir_funclib::registry::{arg_i64, v_f64};
use shamir_types::types::value::QueryValue;

use super::allowlist::ScalarKind;

/// Turns a decimal result into the declared integer or float; anything that
/// would change the value is `out_of_range`.
pub(crate) fn narrow(kind: ScalarKind, value: QueryValue) -> Result<QueryValue, &'static str> {
    match (kind, &value) {
        (ScalarKind::Int, QueryValue::Dec(_)) => arg_i64(std::slice::from_ref(&value), 0)
            .map(QueryValue::Int)
            .map_err(|_| "out_of_range"),
        (ScalarKind::Float, QueryValue::Dec(decimal)) => {
            let float: f64 = decimal.to_string().parse().map_err(|_| "out_of_range")?;
            match v_f64(float) {
                Ok(back) if back == value => Ok(QueryValue::F64(float)),
                _ => Err("out_of_range"),
            }
        }
        _ => Ok(value),
    }
}

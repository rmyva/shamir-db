//! The string and list helpers one module needs, in the order of their planned
//! indices.

use wasm_encoder::Function;

use crate::back::emit::core::module::{EmissionPlan, EmitError};
use crate::back::emit::scalar::RAISE_MESSAGES;
use crate::back::ir::GuestOp;
use crate::back::runtime::{
    emit_char_at, emit_char_len, emit_concat, emit_filter, emit_fold, emit_list_join,
    emit_list_push, emit_list_reverse, emit_list_set, emit_list_slice, emit_map, emit_slice,
    emit_sort, emit_text_reverse, SortKey,
};

/// Kind-2 message of a result or an input above its cap.
pub(crate) const SIZE_MESSAGE: &[u8] = b"size";

/// Static message addresses and the cap the helpers raise and check.
pub(crate) struct GuestLimits {
    pub size_message: u32,
    pub range_message: u32,
    pub bound_message: u32,
    pub string_cap: u64,
}

/// `(type index, body)` per planned helper. Every operand is i32, so the arity
/// picks the runtime type: 7 `(i32) -> i32`, 1 `(i32,i32) -> i32` and
/// 0 `(i32,i32,i32) -> i32`.
pub(crate) fn emit_guest_ops(
    plan: &EmissionPlan,
    limits: &GuestLimits,
) -> Result<Vec<(u32, Function)>, EmitError> {
    let (alloc, raise) = (plan.alloc_index, plan.raise_index);
    let size_len = SIZE_MESSAGE.len() as u32;
    let range_len = RAISE_MESSAGES[2].len() as u32;
    let bound_len = RAISE_MESSAGES[3].len() as u32;
    let sort = |key| emit_sort(key, alloc, raise, limits.size_message, size_len);
    // a lambda is a user function, at its IR index past the user base
    let function_of = |lambda: u32| {
        plan.users_base
            .checked_add(lambda)
            .ok_or(EmitError::Internal("function index overflow"))
    };
    let mut helpers = Vec::with_capacity(plan.guest_ops.len());
    for &(op, _) in &plan.guest_ops {
        let type_index = match op.arity() {
            1 => 7,
            2 => 1,
            _ => 0,
        };
        let function = match op {
            GuestOp::CharLen => emit_char_len(),
            GuestOp::Concat => emit_concat(
                alloc,
                raise,
                limits.size_message,
                size_len,
                limits.string_cap,
            ),
            GuestOp::CharAt => {
                let slice = plan
                    .guest_op_index(GuestOp::Slice)
                    .ok_or(EmitError::Internal("missing slice helper"))?;
                emit_char_at(slice, raise, limits.bound_message, bound_len)
            }
            GuestOp::Slice => emit_slice(alloc, raise, limits.range_message, range_len),
            GuestOp::TextReverse => emit_text_reverse(alloc),
            GuestOp::ListJoin => emit_list_join(alloc),
            GuestOp::ListSlice => emit_list_slice(alloc, raise, limits.range_message, range_len),
            GuestOp::ListSet => emit_list_set(alloc, raise, limits.bound_message, bound_len),
            GuestOp::ListReverse => emit_list_reverse(alloc),
            GuestOp::SortInt => sort(SortKey::Int),
            GuestOp::SortFloat => sort(SortKey::Float),
            // the byte-compare helper is the first equality helper
            GuestOp::SortText => sort(SortKey::Text(plan.eq_base)),
            GuestOp::ListPush => emit_list_push(alloc),
            GuestOp::Map {
                lambda,
                element,
                result,
            } => emit_map(alloc, function_of(lambda)?, element, result),
            GuestOp::Filter { lambda, element } => {
                emit_filter(alloc, function_of(lambda)?, element)
            }
            GuestOp::Fold {
                lambda,
                element,
                acc,
            } => emit_fold(alloc, function_of(lambda)?, element, acc),
            GuestOp::SortBy { lambda, element } => sort(SortKey::Lambda {
                lambda: function_of(lambda)?,
                element,
            }),
        };
        helpers.push((type_index, function));
    }
    Ok(helpers)
}

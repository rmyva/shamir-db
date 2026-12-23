//! The compile-time stack bound: the frames a module can have active at once
//! fit the Wasm stack the engine grants.

use crate::api::{CompileLimits, Span};
use crate::back::ir::{inst_result_kind, InstKind, IrError, IrFunction, IrModule};

/// Recursive frames the emitted depth counter admits at once.
pub(crate) const RECURSION_DEPTH: u32 = 128;

/// 16 bytes per declared local (the baseline tier keeps every one in the
/// frame), six scratch locals, an operand stack reserve and the call itself.
const SLOT_BYTES: u64 = 16;
const SCRATCH_SLOTS: u64 = 6;
const OPERAND_STACK_BYTES: u64 = 320;
const CALL_OVERHEAD_BYTES: u64 = 64;
/// The guest helper between a function and the lambda it calls.
const HELPER_FRAME_BYTES: u64 = 512;

fn frame_bytes(function: &IrFunction, functions: &[IrFunction]) -> u64 {
    let temporaries = function
        .insts
        .iter()
        .filter(|inst| inst_result_kind(&inst.kind, function, functions).is_some())
        .count();
    let slots = (function.params.len() as u64)
        .saturating_add(function.locals.len() as u64)
        .saturating_add(SCRATCH_SLOTS)
        .saturating_add(temporaries as u64);
    slots
        .saturating_mul(SLOT_BYTES)
        .saturating_add(OPERAND_STACK_BYTES)
        .saturating_add(CALL_OVERHEAD_BYTES)
}

/// Checks every recursive frame against its ceiling, then the heaviest call
/// chain of the module against the stack budget. `labels` names the IR
/// functions, in their order.
pub(crate) fn check_stack(
    ir: &IrModule,
    labels: &[(String, Span)],
    limits: &CompileLimits,
) -> Result<(), IrError> {
    let recursive: Vec<bool> = (0..ir.functions.len())
        .map(|index| ir.recursive_functions.get(index).copied().unwrap_or(false))
        .collect();
    let frames: Vec<u64> = ir
        .functions
        .iter()
        .map(|function| frame_bytes(function, &ir.functions))
        .collect();
    let frame_limit = limits.max_recursive_frame_bytes as u64;
    let mut heaviest = None;
    for (index, (&frame, &recurses)) in frames.iter().zip(&recursive).enumerate() {
        if !recurses {
            continue;
        }
        if frame > frame_limit {
            return refusal(labels, index, |name| {
                format!(
                    "recursive function `{name}` has a stack frame of {frame} bytes, \
                     limit {frame_limit}"
                )
            });
        }
        heaviest = heaviest.max(Some(frame));
    }
    // the counter admits 128 frames of all recursive functions together, each
    // behind at most one guest helper
    let recursion = heaviest.map_or(0, |frame| {
        u64::from(RECURSION_DEPTH) * (frame + HELPER_FRAME_BYTES)
    });

    let limit = limits.max_stack_bytes as u64;
    // the function nearest the leaves at which the budget is already crossed
    let crossed = chains(ir, &frames, &recursive)
        .into_iter()
        .map(|chain| chain.saturating_add(recursion))
        .enumerate()
        .filter(|&(_, needed)| needed > limit)
        .min_by_key(|&(_, needed)| needed);
    match crossed {
        Some((index, needed)) => refusal(labels, index, |name| {
            format!(
                "function `{name}` and what it calls need {needed} bytes of stack, \
                 limit {limit}"
            )
        }),
        None => Ok(()),
    }
}

fn refusal(
    labels: &[(String, Span)],
    index: usize,
    message: impl FnOnce(&str) -> String,
) -> Result<(), IrError> {
    let (name, span) = labels
        .get(index)
        .ok_or(IrError::Internal("stack: unnamed function"))?;
    Err(IrError::Stack {
        message: message(name),
        span: *span,
    })
}

/// For each function, the heaviest chain of non-recursive frames starting at
/// it. Recursive functions weigh nothing here, and no other calls form a cycle.
fn chains(ir: &IrModule, frames: &[u64], recursive: &[bool]) -> Vec<u64> {
    let callees: Vec<Vec<(usize, u64)>> = ir
        .functions
        .iter()
        .zip(recursive)
        .map(|(function, &recurses)| {
            let helper = if recurses { 0 } else { HELPER_FRAME_BYTES };
            let mut calls: Vec<(usize, u64)> = function
                .insts
                .iter()
                .filter_map(|inst| match &inst.kind {
                    InstKind::Call { callee, .. } => Some((*callee as usize, 0)),
                    InstKind::GuestOp { op, .. } => {
                        op.lambda().map(|lambda| (lambda as usize, helper))
                    }
                    _ => None,
                })
                .collect();
            calls.sort_unstable();
            calls.dedup();
            calls
        })
        .collect();
    let mut chains = vec![0u64; frames.len()];
    // a longest path settles within one pass per function
    for _ in 0..=frames.len() {
        let mut changed = false;
        for (index, calls) in callees.iter().enumerate() {
            let below = calls
                .iter()
                .map(|&(callee, helper)| {
                    chains
                        .get(callee)
                        .copied()
                        .unwrap_or(0)
                        .saturating_add(helper)
                })
                .max()
                .unwrap_or(0);
            let own = match recursive.get(index) {
                Some(false) => frames.get(index).copied().unwrap_or(0),
                _ => 0,
            };
            let total = own.saturating_add(below);
            if let Some(chain) = chains.get_mut(index) {
                changed |= *chain != total;
                *chain = total;
            }
        }
        if !changed {
            break;
        }
    }
    chains
}

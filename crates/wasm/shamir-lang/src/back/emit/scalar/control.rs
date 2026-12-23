//! Control-flow emission of one scalar IR function under the operand-id
//! contract: every value-producing instruction owns one wasm local, operands
//! are always read with `local.get`, and `LocalSet` copies the immediately
//! preceding instruction's local into its slot (the IR contract).
//!
//! The nesting is not derived here: `back::ir::structure` turns the recorded
//! joins, loop exits and latches into a flat step list (the same walk the
//! verifier runs), and each step is written out as it stands. A loop is the
//! wasm `block { loop { ... } }` shape; a `for` body additionally sits in a
//! `block` so `continue` reaches the increment.

use wasm_encoder::{BlockType, Function, Instruction};

use crate::back::emit::core::module::{EmissionPlan, EmitContext, EmitError};
use crate::back::ir::{structure, BlockId, InstId, IrFunction, Step};

use super::{check_depth, mem32, mem64};

/// Shared read-only emission context threaded through the scalar body
/// emitters; the mutable wasm `Function` stays a separate `&mut` argument.
pub(super) struct EmitEnv<'a> {
    pub(super) plan: &'a EmissionPlan,
    pub(super) ctx: &'a EmitContext,
    pub(super) func: &'a IrFunction,
    /// First scratch local (`params + ir locals`).
    pub(super) base: u32,
    /// `InstId -> Option<value local>`; `None` for non-value instructions.
    pub(super) inst_local: Vec<Option<u32>>,
    /// Highest emitted local index seen so far (binding invariant).
    pub(super) max_local: std::cell::Cell<u32>,
    /// True when the function belongs to a recursive component (the enter/
    /// leave depth counter is emitted around the body and at returns).
    pub(super) recursive: bool,
}

impl EmitEnv<'_> {
    /// The value local of one operand instruction.
    pub(super) fn local_of(&self, id: InstId) -> Result<u32, EmitError> {
        let local = self
            .inst_local
            .get(id.index())
            .copied()
            .flatten()
            .ok_or(EmitError::Internal("operand without a result local"))?;
        self.note_local(local);
        Ok(local)
    }

    /// Tracks the highest emitted local index for the declared-locals check.
    pub(super) fn note_local(&self, index: u32) {
        if index > self.max_local.get() {
            self.max_local.set(index);
        }
    }

    /// The wasm local holding one instruction's own result.
    pub(super) fn result_local(&self, position: usize) -> Option<u32> {
        self.inst_local.get(position).copied().flatten()
    }

    /// i32 scratch locals (s0 at `base`, s1 at `base + 1`).
    pub(super) fn s0(&self) -> u32 {
        let index = self.base;
        self.note_local(index);
        index
    }

    pub(super) fn s1(&self) -> u32 {
        let index = self.base.saturating_add(1);
        self.note_local(index);
        index
    }
}

/// Drives the whole function body from its structured steps; the caller
/// emits the final `Instruction::End` closing the function body.
pub(super) fn drive(env: &EmitEnv, function: &mut Function) -> Result<(), EmitError> {
    let steps = structure(env.func)
        .map_err(|_| EmitError::Internal("unstructured control flow in the IR"))?;
    // Open `if`s and loops, bounded by the wasm nesting limit.
    let mut open = 0usize;
    for step in steps {
        match step {
            Step::Insts(block) => emit_block_insts(env, function, block)?,
            Step::Return(value) => {
                if env.recursive {
                    super::emit_recursion_leave(env, function)?;
                }
                if let Some(value) = value {
                    function.instruction(&Instruction::LocalGet(env.local_of(value)?));
                }
                function.instruction(&Instruction::Return);
            }
            Step::Trap(message) => emit_trap_cell(env, function, message)?,
            Step::Unreachable => {
                function.instruction(&Instruction::Unreachable);
            }
            Step::Br(depth) => {
                function.instruction(&Instruction::Br(depth));
            }
            Step::If(cond) => {
                open += 1;
                check_depth(open)?;
                function.instruction(&Instruction::LocalGet(env.local_of(cond)?));
                function.instruction(&Instruction::If(BlockType::Empty));
            }
            Step::Else => {
                function.instruction(&Instruction::Else);
            }
            Step::EndIf => {
                open = closed(open)?;
                function.instruction(&Instruction::End);
            }
            Step::Loop => {
                open += 1;
                check_depth(open)?;
                function.instruction(&Instruction::Block(BlockType::Empty));
                function.instruction(&Instruction::Loop(BlockType::Empty));
            }
            Step::ExitIf { cond, on } => {
                function.instruction(&Instruction::LocalGet(env.local_of(cond)?));
                if !on {
                    function.instruction(&Instruction::I32Eqz);
                }
                function.instruction(&Instruction::BrIf(1)); // 1 = the loop's outer `block`
            }
            Step::Latched => {
                function.instruction(&Instruction::Block(BlockType::Empty));
            }
            Step::EndLatched => {
                function.instruction(&Instruction::End);
            }
            Step::EndLoop => {
                open = closed(open)?;
                function.instruction(&Instruction::End);
                function.instruction(&Instruction::End);
            }
        }
    }
    if open != 0 {
        return Err(EmitError::Internal("unbalanced label frames"));
    }
    Ok(())
}

fn closed(open: usize) -> Result<usize, EmitError> {
    open.checked_sub(1)
        .ok_or(EmitError::Internal("label underflow"))
}

/// Emits one block's instructions in arena order.
fn emit_block_insts(
    env: &EmitEnv,
    function: &mut Function,
    block: BlockId,
) -> Result<(), EmitError> {
    let data = env
        .func
        .blocks
        .get(block.index())
        .ok_or(EmitError::Internal("block index out of range"))?;
    for offset in 0..data.inst_count {
        let position =
            data.start
                .0
                .checked_add(offset)
                .ok_or(EmitError::Internal("instruction index overflow"))? as usize;
        let inst = env
            .func
            .insts
            .get(position)
            .ok_or(EmitError::Internal("instruction out of range"))?;
        super::insts::emit_inst(env, function, position, inst)?;
    }
    Ok(())
}

/// Finding 13: kind-1 raise whose message operand is the string CELL (the
/// payload word holds the pointer), then `unreachable`.
fn emit_trap_cell(
    env: &EmitEnv,
    function: &mut Function,
    message: InstId,
) -> Result<(), EmitError> {
    let s0 = env.s0();
    function.instruction(&Instruction::LocalGet(env.local_of(message)?));
    function.instruction(&Instruction::LocalSet(s0));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::LocalGet(s0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalGet(s0));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::Call(env.plan.raise_index));
    function.instruction(&Instruction::Unreachable);
    Ok(())
}

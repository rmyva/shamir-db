//! Emission of the `scalar_call` bridge of qualified funclib builtins.

use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::emit::core::module::EmissionPlan;
use crate::back::runtime::{
    CONTEXT_INPUT_LEN_OFFSET, CONTEXT_INPUT_PTR_OFFSET, CONTEXT_KEEP_ORDER_OFFSET,
    CONTEXT_KEY_MODE_OFFSET, CONTEXT_OUTPUT_LEN_OFFSET, CONTEXT_OUTPUT_PTR_OFFSET, KEY_MODE_RECORD,
};

use super::db::implementation::{emit_context_init, CONTEXT_DB_BUFFER_OFFSET, DB_BUFFER_BYTES};

fn mem32(offset: u32) -> MemArg {
    MemArg {
        offset: u64::from(offset),
        align: 2,
        memory_index: 0,
    }
}

fn mem64(offset: u32) -> MemArg {
    MemArg {
        offset: u64::from(offset),
        align: 3,
        memory_index: 0,
    }
}

/// Stores a constant at `ctx + offset`.
fn store_const(function: &mut Function, ctx: u32, offset: u32, value: i32) {
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Const(value));
    function.instruction(&Instruction::I32Store(mem32(offset)));
}

/// Emits `(name cell, argument list cell) -> decoded root cell`: the list is
/// encoded into the shared argument buffer (an oversized list raises the
/// encoder's codec error), the host is called and its reply decoded. A zero
/// reply is a kind-4 host-contract failure.
pub(crate) fn emit_scalar_call_helper(plan: &EmissionPlan, import_index: u32) -> Function {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    // params: 0 name cell, 1 argument cell
    let buffer = 2;
    let arg_len = 3;
    let cell = 4;
    let packed = 5;
    let mut function = Function::new([(3, ValType::I32), (1, ValType::I64)]);

    emit_context_init(&mut function, &bases, DB_BUFFER_BYTES);
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Load(mem32(CONTEXT_DB_BUFFER_OFFSET)));
    function.instruction(&Instruction::LocalTee(buffer));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(DB_BUFFER_BYTES as i32));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(buffer));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(buffer));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_DB_BUFFER_OFFSET)));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(buffer));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_OUTPUT_PTR_OFFSET)));
    store_const(&mut function, ctx, CONTEXT_OUTPUT_LEN_OFFSET, 0);
    store_const(&mut function, ctx, CONTEXT_KEY_MODE_OFFSET, KEY_MODE_RECORD);
    store_const(&mut function, ctx, CONTEXT_KEEP_ORDER_OFFSET, 0);

    // the encoder reads its root from the scratch cell
    for offset in [0u32, 4] {
        function.instruction(&Instruction::I32Const(bases.scratch as i32));
        function.instruction(&Instruction::LocalGet(1));
        function.instruction(&Instruction::I32Load(mem32(offset)));
        function.instruction(&Instruction::I32Store(mem32(offset)));
    }
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::Call(plan.encode_index));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Load(mem32(CONTEXT_OUTPUT_LEN_OFFSET)));
    function.instruction(&Instruction::LocalSet(arg_len));

    // import(name ptr, name len, args ptr, args len)
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalGet(buffer));
    function.instruction(&Instruction::LocalGet(arg_len));
    function.instruction(&Instruction::Call(import_index));
    function.instruction(&Instruction::LocalTee(packed));
    function.instruction(&Instruction::I64Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Const(plan.msg_arg as i32));
    function.instruction(&Instruction::I32Const(3));
    function.instruction(&Instruction::Call(plan.raise_index));
    function.instruction(&Instruction::Unreachable);
    function.instruction(&Instruction::End);

    emit_context_init(&mut function, &bases, bases.output_cap);
    store_const(&mut function, ctx, CONTEXT_KEY_MODE_OFFSET, KEY_MODE_RECORD);
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(packed));
    function.instruction(&Instruction::I64Const(32));
    function.instruction(&Instruction::I64ShrU);
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_PTR_OFFSET)));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(packed));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_LEN_OFFSET)));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::Call(plan.decode_index));
    // fresh cell: the scratch slot is reused by the next call
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(cell));
    for offset in [0u32, 4] {
        function.instruction(&Instruction::LocalGet(cell));
        function.instruction(&Instruction::I32Const(bases.scratch as i32));
        function.instruction(&Instruction::I32Load(mem32(offset)));
        function.instruction(&Instruction::I32Store(mem32(offset)));
    }
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::End);
    function
}

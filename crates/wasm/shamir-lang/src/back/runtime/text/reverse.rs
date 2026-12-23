use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::runtime::mem::copy::emit_copy;

const BYTE: MemArg = MemArg {
    offset: 0,
    align: 0,
    memory_index: 0,
};
const AUX: MemArg = MemArg {
    offset: 4,
    align: 2,
    memory_index: 0,
};
const TAG: MemArg = MemArg {
    offset: 0,
    align: 2,
    memory_index: 0,
};
const PAYLOAD: MemArg = MemArg {
    offset: 8,
    align: 3,
    memory_index: 0,
};

/// `(string cell) -> cell`: the code points in reverse order, as
/// `strings::reverse` orders them.
pub(crate) fn emit_text_reverse(alloc_index: u32) -> Function {
    let mut function = Function::new([(7, ValType::I32)]);
    let cell = 0;
    let (out, len, pos, end, next, dst, n) = (1, 2, 3, 4, 5, 6, 7);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Load(AUX));
    function.instruction(&Instruction::LocalTee(len));
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(alloc_index));
    function.instruction(&Instruction::LocalSet(out));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Load(TAG));
    function.instruction(&Instruction::I32Store(TAG));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::LocalGet(len));
    function.instruction(&Instruction::I32Store(AUX));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(PAYLOAD));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I64Load(PAYLOAD));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalTee(pos));
    function.instruction(&Instruction::LocalGet(len));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(end));

    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::LocalGet(end));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    // `next` is the start of the following code point
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::LocalSet(next));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(next));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalTee(next));
    function.instruction(&Instruction::LocalGet(end));
    function.instruction(&Instruction::I32LtU);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(next));
    function.instruction(&Instruction::I32Load8U(BYTE));
    function.instruction(&Instruction::I32Const(0xc0));
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::I32Const(0x80));
    function.instruction(&Instruction::I32Eq);
    // the loop is one level above the `if`
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    // its mirrored place: `out + 16 + (end - next)`
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalGet(end));
    function.instruction(&Instruction::LocalGet(next));
    function.instruction(&Instruction::I32Sub);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(dst));
    function.instruction(&Instruction::LocalGet(next));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::I32Sub);
    function.instruction(&Instruction::LocalSet(n));
    // the copy leaves `pos` at `next`
    emit_copy(&mut function, dst, pos, n);
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::End);
    function
}

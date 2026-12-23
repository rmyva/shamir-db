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

/// `(string cell, start, len) -> cell`: `len` code points from `start`, both
/// counted as `strings::substring` counts them: a start past the end is empty
/// and a long length stops at the end. A negative argument raises kind 2 with
/// the message at `message` (`message_len` bytes).
pub(crate) fn emit_slice(
    alloc_index: u32,
    raise_index: u32,
    message: u32,
    message_len: u32,
) -> Function {
    let mut function = Function::new([(7, ValType::I32)]);
    let (cell, start, len) = (0, 1, 2);
    let (pos, end, begin, out, dst, src, n) = (3, 4, 5, 6, 7, 8, 9);
    function.instruction(&Instruction::LocalGet(start));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32LtS);
    function.instruction(&Instruction::LocalGet(len));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32LtS);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Const(message as i32));
    function.instruction(&Instruction::I32Const(message_len as i32));
    function.instruction(&Instruction::Call(raise_index));
    function.instruction(&Instruction::Unreachable);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I64Load(PAYLOAD));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalTee(pos));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Load(AUX));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(end));

    skip(&mut function, pos, end, start);
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::LocalSet(begin));
    skip(&mut function, pos, end, len);

    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::LocalGet(begin));
    function.instruction(&Instruction::I32Sub);
    function.instruction(&Instruction::LocalTee(n));
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(alloc_index));
    function.instruction(&Instruction::LocalSet(out));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Load(TAG));
    function.instruction(&Instruction::I32Store(TAG));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::LocalGet(n));
    function.instruction(&Instruction::I32Store(AUX));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalTee(dst));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(PAYLOAD));
    function.instruction(&Instruction::LocalGet(begin));
    function.instruction(&Instruction::LocalSet(src));
    emit_copy(&mut function, dst, src, n);
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::End);
    function
}

/// Advances `pos` over at most `count` code points, not past `end`; `count` is
/// consumed.
fn skip(function: &mut Function, pos: u32, end: u32, count: u32) {
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::LocalGet(end));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    step(function, pos);
    // the continuation bytes of the same code point
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::LocalGet(end));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::I32Load8U(BYTE));
    function.instruction(&Instruction::I32Const(0xc0));
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::I32Const(0x80));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::BrIf(1));
    step(function, pos);
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Sub);
    function.instruction(&Instruction::LocalSet(count));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
}

fn step(function: &mut Function, pos: u32) {
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(pos));
}

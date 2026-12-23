use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::runtime::mem::copy::emit_copy;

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

/// `(left cell, right cell) -> cell`: both of one family, which the result
/// keeps. A result above `cap` bytes raises kind 2 with the message at
/// `message` (`message_len` bytes) before anything is allocated.
pub(crate) fn emit_concat(
    alloc_index: u32,
    raise_index: u32,
    message: u32,
    message_len: u32,
    cap: u64,
) -> Function {
    let mut function = Function::new([(6, ValType::I32)]);
    let (left, right) = (0, 1);
    let (left_len, right_len, cell, dst, src, n) = (2, 3, 4, 5, 6, 7);
    for (operand, length) in [(left, left_len), (right, right_len)] {
        function.instruction(&Instruction::LocalGet(operand));
        function.instruction(&Instruction::I32Load(AUX));
        function.instruction(&Instruction::LocalSet(length));
    }
    // the sum is taken in i64, so it cannot wrap under the cap
    function.instruction(&Instruction::LocalGet(left_len));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::LocalGet(right_len));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Add);
    function.instruction(&Instruction::I64Const(cap as i64));
    function.instruction(&Instruction::I64GtU);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Const(message as i32));
    function.instruction(&Instruction::I32Const(message_len as i32));
    function.instruction(&Instruction::Call(raise_index));
    function.instruction(&Instruction::Unreachable);
    function.instruction(&Instruction::End);
    // one allocation: the 16-byte cell, then its bytes
    function.instruction(&Instruction::LocalGet(left_len));
    function.instruction(&Instruction::LocalGet(right_len));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(alloc_index));
    function.instruction(&Instruction::LocalSet(cell));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(left));
    function.instruction(&Instruction::I32Load(TAG));
    function.instruction(&Instruction::I32Store(TAG));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(left_len));
    function.instruction(&Instruction::LocalGet(right_len));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Store(AUX));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalTee(dst));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(PAYLOAD));
    for (operand, length) in [(left, left_len), (right, right_len)] {
        function.instruction(&Instruction::LocalGet(operand));
        function.instruction(&Instruction::I64Load(PAYLOAD));
        function.instruction(&Instruction::I32WrapI64);
        function.instruction(&Instruction::LocalSet(src));
        function.instruction(&Instruction::LocalGet(length));
        function.instruction(&Instruction::LocalSet(n));
        // `dst` ends at the end of the left bytes, where the right ones start
        emit_copy(&mut function, dst, src, n);
    }
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::End);
    function
}

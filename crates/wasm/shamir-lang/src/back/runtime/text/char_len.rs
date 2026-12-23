use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

/// `(string cell) -> i32`: the code points, one per byte that is not a UTF-8
/// continuation byte.
pub(crate) fn emit_char_len() -> Function {
    let mut function = Function::new([(3, ValType::I32)]);
    let (cell, pos, end, count) = (0, 1, 2, 3);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I64Load(MemArg {
        offset: 8,
        align: 3,
        memory_index: 0,
    }));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalTee(pos));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Load(MemArg {
        offset: 4,
        align: 2,
        memory_index: 0,
    }));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(end));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::LocalGet(end));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::I32Load8U(MemArg {
        offset: 0,
        align: 0,
        memory_index: 0,
    }));
    function.instruction(&Instruction::I32Const(0xc0));
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::I32Const(0x80));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(count));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(pos));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::End);
    function
}

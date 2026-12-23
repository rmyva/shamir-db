use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

/// `(string cell, index) -> cell`: the one-code-point string at `index`, taken
/// through the slice helper. An index outside the string raises kind 2 with
/// the message at `message` (`message_len` bytes).
pub(crate) fn emit_char_at(
    slice_index: u32,
    raise_index: u32,
    message: u32,
    message_len: u32,
) -> Function {
    let mut function = Function::new([(1, ValType::I32)]);
    let (cell, index, out) = (0, 1, 2);
    let raise = |function: &mut Function| {
        function.instruction(&Instruction::If(BlockType::Empty));
        function.instruction(&Instruction::I32Const(2));
        function.instruction(&Instruction::I32Const(message as i32));
        function.instruction(&Instruction::I32Const(message_len as i32));
        function.instruction(&Instruction::Call(raise_index));
        function.instruction(&Instruction::Unreachable);
        function.instruction(&Instruction::End);
    };
    function.instruction(&Instruction::LocalGet(index));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32LtS);
    raise(&mut function);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(index));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::Call(slice_index));
    function.instruction(&Instruction::LocalTee(out));
    // an empty slice: the index is past the last code point
    function.instruction(&Instruction::I32Load(MemArg {
        offset: 4,
        align: 2,
        memory_index: 0,
    }));
    function.instruction(&Instruction::I32Eqz);
    raise(&mut function);
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::End);
    function
}

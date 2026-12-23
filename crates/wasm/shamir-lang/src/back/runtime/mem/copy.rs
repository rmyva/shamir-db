//! The byte copy of the guest helpers. A loop, not `memory.copy`: fuel is
//! charged per instruction, so the work of a copy follows its length.

use wasm_encoder::{BlockType, Function, Instruction, MemArg};

const UNALIGNED: MemArg = MemArg {
    offset: 0,
    align: 0,
    memory_index: 0,
};

/// Copies `n` bytes from `src` to `dst` (locals), advancing both and leaving
/// `n` at zero.
pub(in crate::back::runtime) fn emit_copy(function: &mut Function, dst: u32, src: u32, n: u32) {
    // whole words, then the tail
    copy_loop(function, dst, src, n, 8);
    copy_loop(function, dst, src, n, 1);
}

fn copy_loop(function: &mut Function, dst: u32, src: u32, n: u32, width: i32) {
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(n));
    function.instruction(&Instruction::I32Const(width));
    function.instruction(&Instruction::I32LtU);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(dst));
    function.instruction(&Instruction::LocalGet(src));
    if width == 8 {
        function.instruction(&Instruction::I64Load(UNALIGNED));
        function.instruction(&Instruction::I64Store(UNALIGNED));
    } else {
        function.instruction(&Instruction::I32Load8U(UNALIGNED));
        function.instruction(&Instruction::I32Store8(UNALIGNED));
    }
    for (local, step) in [(dst, width), (src, width), (n, -width)] {
        function.instruction(&Instruction::LocalGet(local));
        function.instruction(&Instruction::I32Const(step));
        function.instruction(&Instruction::I32Add);
        function.instruction(&Instruction::LocalSet(local));
    }
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
}

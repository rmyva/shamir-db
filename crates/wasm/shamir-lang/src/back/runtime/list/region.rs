//! What every list helper does with element regions.

use wasm_encoder::{Function, Instruction, MemArg};

/// Bytes of one element cell, as a shift.
pub(super) const CELL_SHIFT: i32 = 4;
pub(super) const TAG: MemArg = MemArg {
    offset: 0,
    align: 2,
    memory_index: 0,
};
pub(super) const AUX: MemArg = MemArg {
    offset: 4,
    align: 2,
    memory_index: 0,
};
pub(super) const PAYLOAD: MemArg = MemArg {
    offset: 8,
    align: 3,
    memory_index: 0,
};
/// The written-length word of a `push` region header.
pub(super) const USED: MemArg = MemArg {
    offset: 0,
    align: 2,
    memory_index: 0,
};
/// The two words of a cell.
const WORDS: [MemArg; 2] = [
    MemArg {
        offset: 0,
        align: 0,
        memory_index: 0,
    },
    MemArg {
        offset: 8,
        align: 0,
        memory_index: 0,
    },
];
const LIST_TAG: i32 = 8;

/// Pushes the address of the element region of the list cell in `list`.
pub(super) fn elements(function: &mut Function, list: u32) {
    function.instruction(&Instruction::LocalGet(list));
    function.instruction(&Instruction::I64Load(PAYLOAD));
    function.instruction(&Instruction::I32WrapI64);
}

/// Allocates a region of `count` cells into `region`.
pub(super) fn alloc_region(function: &mut Function, alloc_index: u32, count: u32, region: u32) {
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32Const(CELL_SHIFT));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::Call(alloc_index));
    function.instruction(&Instruction::LocalSet(region));
}

/// Pushes `base + index * 16`.
pub(super) fn element(function: &mut Function, base: u32, index: u32) {
    function.instruction(&Instruction::LocalGet(base));
    function.instruction(&Instruction::LocalGet(index));
    function.instruction(&Instruction::I32Const(CELL_SHIFT));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
}

/// Copies the cell at the address in `source` to the address in `dest`.
pub(super) fn copy_cell(function: &mut Function, dest: u32, source: u32) {
    for word in WORDS {
        function.instruction(&Instruction::LocalGet(dest));
        function.instruction(&Instruction::LocalGet(source));
        function.instruction(&Instruction::I64Load(word));
        function.instruction(&Instruction::I64Store(word));
    }
}

/// Allocates the list cell of `count` elements at `region` into `cell` and
/// pushes it, the helper's result.
pub(super) fn finish_list(
    function: &mut Function,
    alloc_index: u32,
    count: u32,
    region: u32,
    cell: u32,
) {
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::Call(alloc_index));
    function.instruction(&Instruction::LocalSet(cell));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Const(LIST_TAG));
    function.instruction(&Instruction::I32Store(TAG));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32Store(AUX));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(PAYLOAD));
    function.instruction(&Instruction::LocalGet(cell));
}

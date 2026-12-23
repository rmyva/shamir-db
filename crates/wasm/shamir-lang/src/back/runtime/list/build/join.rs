use wasm_encoder::{Function, Instruction, ValType};

use super::super::region::{alloc_region, elements, finish_list, AUX, CELL_SHIFT};
use crate::back::runtime::mem::copy::emit_copy;

/// `(left list, right list) -> cell`: the elements of both. Its size is bounded
/// by the guest memory, which the allocator checks before growing.
pub(crate) fn emit_list_join(alloc_index: u32) -> Function {
    let mut function = Function::new([(6, ValType::I32)]);
    let (left, right) = (0, 1);
    let (count, region, dst, src, n, cell) = (2, 3, 4, 5, 6, 7);
    function.instruction(&Instruction::LocalGet(left));
    function.instruction(&Instruction::I32Load(AUX));
    function.instruction(&Instruction::LocalGet(right));
    function.instruction(&Instruction::I32Load(AUX));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(count));
    alloc_region(&mut function, alloc_index, count, region);
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::LocalSet(dst));
    // `dst` ends at the end of the left cells, where the right ones start
    for list in [left, right] {
        elements(&mut function, list);
        function.instruction(&Instruction::LocalSet(src));
        function.instruction(&Instruction::LocalGet(list));
        function.instruction(&Instruction::I32Load(AUX));
        function.instruction(&Instruction::I32Const(CELL_SHIFT));
        function.instruction(&Instruction::I32Shl);
        function.instruction(&Instruction::LocalSet(n));
        emit_copy(&mut function, dst, src, n);
    }
    finish_list(&mut function, alloc_index, count, region, cell);
    function.instruction(&Instruction::End);
    function
}

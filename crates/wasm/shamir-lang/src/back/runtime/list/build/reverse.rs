use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::super::region::{alloc_region, copy_cell, element, elements, finish_list, AUX};

/// `(list) -> cell`: the elements in reverse order.
pub(crate) fn emit_list_reverse(alloc_index: u32) -> Function {
    let mut function = Function::new([(7, ValType::I32)]);
    let list = 0;
    let (count, region, base, index, dst, src, cell) = (1, 2, 3, 4, 5, 6, 7);
    function.instruction(&Instruction::LocalGet(list));
    function.instruction(&Instruction::I32Load(AUX));
    function.instruction(&Instruction::LocalSet(count));
    alloc_region(&mut function, alloc_index, count, region);
    elements(&mut function, list);
    function.instruction(&Instruction::LocalSet(base));
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::LocalSet(dst));
    // `index` counts down over the source
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::LocalSet(index));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(index));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(index));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Sub);
    function.instruction(&Instruction::LocalSet(index));
    element(&mut function, base, index);
    function.instruction(&Instruction::LocalSet(src));
    copy_cell(&mut function, dst, src);
    function.instruction(&Instruction::LocalGet(dst));
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(dst));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    finish_list(&mut function, alloc_index, count, region, cell);
    function.instruction(&Instruction::End);
    function
}

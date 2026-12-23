use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::super::region::{
    alloc_region, copy_cell, element, elements, finish_list, AUX, CELL_SHIFT,
};
use crate::back::runtime::error::emit_raise;
use crate::back::runtime::mem::copy::emit_copy;

/// `(list, index, element cell) -> cell`: a copy with the element at `index`
/// replaced. An index outside the list raises kind 2 with the message at
/// `message`.
pub(crate) fn emit_list_set(
    alloc_index: u32,
    raise_index: u32,
    message: u32,
    message_len: u32,
) -> Function {
    let mut function = Function::new([(7, ValType::I32)]);
    let (list, index, value) = (0, 1, 2);
    let (count, region, dst, src, n, slot, cell) = (3, 4, 5, 6, 7, 8, 9);
    function.instruction(&Instruction::LocalGet(list));
    function.instruction(&Instruction::I32Load(AUX));
    function.instruction(&Instruction::LocalSet(count));
    // unsigned: a negative index is above every count
    function.instruction(&Instruction::LocalGet(index));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::If(BlockType::Empty));
    emit_raise(&mut function, raise_index, message, message_len);
    function.instruction(&Instruction::End);
    alloc_region(&mut function, alloc_index, count, region);
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::LocalSet(dst));
    elements(&mut function, list);
    function.instruction(&Instruction::LocalSet(src));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32Const(CELL_SHIFT));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::LocalSet(n));
    emit_copy(&mut function, dst, src, n);
    element(&mut function, region, index);
    function.instruction(&Instruction::LocalSet(slot));
    copy_cell(&mut function, slot, value);
    finish_list(&mut function, alloc_index, count, region, cell);
    function.instruction(&Instruction::End);
    function
}

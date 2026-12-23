use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::super::region::{alloc_region, element, elements, finish_list, AUX, CELL_SHIFT};
use crate::back::runtime::error::emit_raise;
use crate::back::runtime::mem::copy::emit_copy;

/// `(list, start, len) -> cell`, by the rules of the string slice: a start
/// past the end is empty, a long length stops at the end and a negative
/// argument raises kind 2 with the message at `message`.
pub(crate) fn emit_list_slice(
    alloc_index: u32,
    raise_index: u32,
    message: u32,
    message_len: u32,
) -> Function {
    let mut function = Function::new([(7, ValType::I32)]);
    let (list, start, len) = (0, 1, 2);
    let (total, base, region, dst, src, n, cell) = (3, 4, 5, 6, 7, 8, 9);
    function.instruction(&Instruction::LocalGet(start));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32LtS);
    function.instruction(&Instruction::LocalGet(len));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32LtS);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::If(BlockType::Empty));
    emit_raise(&mut function, raise_index, message, message_len);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(list));
    function.instruction(&Instruction::I32Load(AUX));
    function.instruction(&Instruction::LocalSet(total));
    // start = min(start, total)
    min(&mut function, start, total);
    function.instruction(&Instruction::LocalSet(start));
    // len = min(len, total - start)
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::LocalGet(start));
    function.instruction(&Instruction::I32Sub);
    function.instruction(&Instruction::LocalSet(total));
    min(&mut function, len, total);
    function.instruction(&Instruction::LocalSet(len));

    elements(&mut function, list);
    function.instruction(&Instruction::LocalSet(base));
    element(&mut function, base, start);
    function.instruction(&Instruction::LocalSet(src));
    alloc_region(&mut function, alloc_index, len, region);
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::LocalSet(dst));
    function.instruction(&Instruction::LocalGet(len));
    function.instruction(&Instruction::I32Const(CELL_SHIFT));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::LocalSet(n));
    emit_copy(&mut function, dst, src, n);
    finish_list(&mut function, alloc_index, len, region, cell);
    function.instruction(&Instruction::End);
    function
}

/// Pushes the unsigned minimum of two locals.
fn min(function: &mut Function, a: u32, b: u32) {
    function.instruction(&Instruction::LocalGet(a));
    function.instruction(&Instruction::LocalGet(b));
    function.instruction(&Instruction::LocalGet(a));
    function.instruction(&Instruction::LocalGet(b));
    function.instruction(&Instruction::I32LtU);
    function.instruction(&Instruction::Select);
}

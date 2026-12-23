use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::super::region::{element, elements, AUX};
use super::value::{load_value, store_value, val_type};
use crate::back::ir::ValueShape;

const LIST: u32 = 0;
const INITIAL: u32 = 1;
const CAPTURES: u32 = 2;
const COUNT: u32 = 3;
const SOURCE: u32 = 4;
const INDEX: u32 = 5;
const ELEMENT: u32 = 6;
const OUT: u32 = 7;
const ACC: u32 = 8;

/// `(list, initial cell, captures) -> cell`: the accumulator after every
/// element. A scalar accumulator stays in a local and is boxed once; a `Cell`
/// accumulator is the pointer the lambda returned.
pub(crate) fn emit_fold(
    alloc_index: u32,
    lambda: u32,
    element_shape: ValueShape,
    acc_shape: ValueShape,
) -> Function {
    let mut function = Function::new([(5, ValType::I32), (1, val_type(acc_shape))]);
    let f = &mut function;
    f.instruction(&Instruction::LocalGet(LIST));
    f.instruction(&Instruction::I32Load(AUX));
    f.instruction(&Instruction::LocalSet(COUNT));
    load_value(f, INITIAL, acc_shape);
    f.instruction(&Instruction::LocalSet(ACC));
    elements(f, LIST);
    f.instruction(&Instruction::LocalSet(SOURCE));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(INDEX));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));
    element(f, SOURCE, INDEX);
    f.instruction(&Instruction::LocalSet(ELEMENT));
    f.instruction(&Instruction::LocalGet(CAPTURES));
    f.instruction(&Instruction::LocalGet(ACC));
    load_value(f, ELEMENT, element_shape);
    f.instruction(&Instruction::Call(lambda));
    f.instruction(&Instruction::LocalSet(ACC));
    f.instruction(&Instruction::LocalGet(INDEX));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(INDEX));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    if acc_shape == ValueShape::Cell {
        f.instruction(&Instruction::LocalGet(ACC));
    } else {
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(alloc_index));
        f.instruction(&Instruction::LocalSet(OUT));
        store_value(f, OUT, ACC, acc_shape);
        f.instruction(&Instruction::LocalGet(OUT));
    }
    f.instruction(&Instruction::End);
    function
}

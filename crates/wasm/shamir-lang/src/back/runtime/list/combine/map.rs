use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::super::region::{alloc_region, element, elements, finish_list, AUX};
use super::value::{load_value, store_value, val_type};
use crate::back::ir::ValueShape;

const LIST: u32 = 0;
const CAPTURES: u32 = 1;
const COUNT: u32 = 2;
const REGION: u32 = 3;
const SOURCE: u32 = 4;
const INDEX: u32 = 5;
const ELEMENT: u32 = 6;
const DEST: u32 = 7;
const CELL: u32 = 8;
const RESULT: u32 = 9;

/// `(list, captures) -> cell`: the lambda applied to every element, into one
/// region allocated up front.
pub(crate) fn emit_map(
    alloc_index: u32,
    lambda: u32,
    element_shape: ValueShape,
    result_shape: ValueShape,
) -> Function {
    let mut function = Function::new([(7, ValType::I32), (1, val_type(result_shape))]);
    let f = &mut function;
    f.instruction(&Instruction::LocalGet(LIST));
    f.instruction(&Instruction::I32Load(AUX));
    f.instruction(&Instruction::LocalSet(COUNT));
    alloc_region(f, alloc_index, COUNT, REGION);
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
    load_value(f, ELEMENT, element_shape);
    f.instruction(&Instruction::Call(lambda));
    f.instruction(&Instruction::LocalSet(RESULT));
    element(f, REGION, INDEX);
    f.instruction(&Instruction::LocalSet(DEST));
    store_value(f, DEST, RESULT, result_shape);
    f.instruction(&Instruction::LocalGet(INDEX));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(INDEX));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    finish_list(f, alloc_index, COUNT, REGION, CELL);
    f.instruction(&Instruction::End);
    function
}

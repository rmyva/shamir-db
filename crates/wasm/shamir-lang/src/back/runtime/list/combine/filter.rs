use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::super::region::{alloc_region, copy_cell, element, elements, finish_list, AUX};
use super::value::load_value;
use crate::back::ir::ValueShape;

const LIST: u32 = 0;
const CAPTURES: u32 = 1;
const COUNT: u32 = 2;
const REGION: u32 = 3;
const SOURCE: u32 = 4;
const INDEX: u32 = 5;
const KEPT: u32 = 6;
const ELEMENT: u32 = 7;
const DEST: u32 = 8;
const CELL: u32 = 9;

/// `(list, captures) -> cell`: the elements the lambda keeps, into one region
/// of the source length.
pub(crate) fn emit_filter(alloc_index: u32, lambda: u32, element_shape: ValueShape) -> Function {
    let mut function = Function::new([(8, ValType::I32)]);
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
    f.instruction(&Instruction::If(BlockType::Empty));
    element(f, REGION, KEPT);
    f.instruction(&Instruction::LocalSet(DEST));
    copy_cell(f, DEST, ELEMENT);
    f.instruction(&Instruction::LocalGet(KEPT));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(KEPT));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(INDEX));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(INDEX));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    finish_list(f, alloc_index, KEPT, REGION, CELL);
    f.instruction(&Instruction::End);
    function
}

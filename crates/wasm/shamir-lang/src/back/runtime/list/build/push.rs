//! `push` with spare capacity. A region `push` allocated starts after a
//! 16-byte header holding the number of elements written into it. Appending to
//! the list that holds them all writes in place; appending to any shorter list
//! over the same region copies, so no list ever sees a later element.

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::super::region::{alloc_region, copy_cell, element, AUX, CELL_SHIFT, PAYLOAD, TAG, USED};
use crate::back::runtime::mem::copy::emit_copy;

/// Capacity of the first region a `push` allocates.
const MIN_CAPACITY: i32 = 4;
const LIST_TAG: i32 = 8;

const LIST: u32 = 0;
const VALUE: u32 = 1;
const COUNT: u32 = 2;
const REGION: u32 = 3;
const CAPACITY: u32 = 4;
const HEADER: u32 = 5;
const SLOTS: u32 = 6;
const DST: u32 = 7;
const SRC: u32 = 8;
const BYTES: u32 = 9;
const CELL: u32 = 10;
const SLOT: u32 = 11;

/// `(list, element cell) -> cell`: the list with the element appended. Its
/// size is bounded by the guest memory, which the allocator checks.
pub(crate) fn emit_list_push(alloc_index: u32) -> Function {
    let mut function = Function::new([(10, ValType::I32)]);
    let f = &mut function;
    f.instruction(&Instruction::LocalGet(LIST));
    f.instruction(&Instruction::I32Load(AUX));
    f.instruction(&Instruction::LocalSet(COUNT));
    f.instruction(&Instruction::LocalGet(LIST));
    f.instruction(&Instruction::I64Load(PAYLOAD));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(REGION));
    f.instruction(&Instruction::LocalGet(LIST));
    f.instruction(&Instruction::I64Load(PAYLOAD));
    f.instruction(&Instruction::I64Const(32));
    f.instruction(&Instruction::I64ShrU);
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(CAPACITY));

    // in place: spare capacity, and nothing appended past this list yet
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::LocalGet(CAPACITY));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(REGION));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalTee(HEADER));
    f.instruction(&Instruction::I32Load(USED));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    append(f, alloc_index);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // a new region of at least twice the elements
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(CAPACITY));
    f.instruction(&Instruction::I32Const(MIN_CAPACITY));
    f.instruction(&Instruction::LocalGet(CAPACITY));
    f.instruction(&Instruction::I32Const(MIN_CAPACITY));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalSet(CAPACITY));
    // the header cell and the slots in one block
    f.instruction(&Instruction::LocalGet(CAPACITY));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(SLOTS));
    alloc_region(f, alloc_index, SLOTS, HEADER);
    f.instruction(&Instruction::LocalGet(HEADER));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(DST));
    f.instruction(&Instruction::LocalGet(REGION));
    f.instruction(&Instruction::LocalSet(SRC));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32Const(CELL_SHIFT));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(BYTES));
    f.instruction(&Instruction::LocalSet(REGION));
    emit_copy(f, DST, SRC, BYTES);
    append(f, alloc_index);
    f.instruction(&Instruction::End);
    function
}

/// Writes `VALUE` at `REGION[COUNT]`, records the new length in the header at
/// `HEADER` and pushes the new list cell, with `CAPACITY` in its payload.
fn append(f: &mut Function, alloc_index: u32) {
    element(f, REGION, COUNT);
    f.instruction(&Instruction::LocalSet(SLOT));
    copy_cell(f, SLOT, VALUE);
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(COUNT));
    f.instruction(&Instruction::LocalGet(HEADER));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32Store(USED));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(alloc_index));
    f.instruction(&Instruction::LocalSet(CELL));
    f.instruction(&Instruction::LocalGet(CELL));
    f.instruction(&Instruction::I32Const(LIST_TAG));
    f.instruction(&Instruction::I32Store(TAG));
    f.instruction(&Instruction::LocalGet(CELL));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32Store(AUX));
    f.instruction(&Instruction::LocalGet(CELL));
    f.instruction(&Instruction::LocalGet(CAPACITY));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Const(32));
    f.instruction(&Instruction::I64Shl);
    f.instruction(&Instruction::LocalGet(REGION));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Or);
    f.instruction(&Instruction::I64Store(PAYLOAD));
    f.instruction(&Instruction::LocalGet(CELL));
}

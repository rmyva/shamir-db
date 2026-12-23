//! Bottom-up merge sort of element cells: stable, `O(n log n)` work paid in
//! fuel.

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::combine::load_value;
use super::region::{
    alloc_region, copy_cell, element, elements, finish_list, AUX, CELL_SHIFT, PAYLOAD,
};
use crate::back::ir::ValueShape;
use crate::back::runtime::error::emit_raise;
use crate::back::runtime::mem::copy::emit_copy;

/// Longest list `sort` takes, the container entry cap.
const MAX_SORT_ELEMENTS: i32 = 100_000;

/// How two element cells are ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SortKey {
    /// Signed payload of integer cells.
    Int,
    /// f64 payload; NaN after every number, `-0.0` equal to `0.0`.
    Float,
    /// String cells, through the byte-compare helper at this index.
    Text(u32),
    /// The comparator lambda at this index, `(captures, a, b) -> i32`, over
    /// elements of this shape; negative orders `a` first.
    Lambda { lambda: u32, element: ValueShape },
}

const LIST: u32 = 0;
/// The second parameter of a lambda sort; an unused local otherwise.
const CAPTURES: u32 = 1;
const COUNT: u32 = 2;
const FROM: u32 = 3;
const TO: u32 = 4;
const WIDTH: u32 = 5;
const LO: u32 = 6;
const MID: u32 = 7;
const HI: u32 = 8;
const LEFT: u32 = 9;
const RIGHT: u32 = 10;
const OUT: u32 = 11;
const LEFT_CELL: u32 = 12;
const RIGHT_CELL: u32 = 13;
const DEST: u32 = 14;
const TAKE_RIGHT: u32 = 15;
const DST: u32 = 16;
const SRC: u32 = 17;
const BYTES: u32 = 18;

/// `(list) -> cell`, or `(list, captures) -> cell` for a lambda: the elements
/// in ascending order. A list above `MAX_SORT_ELEMENTS` raises kind 2 with the
/// message at `message` before anything is allocated.
pub(crate) fn emit_sort(
    key: SortKey,
    alloc_index: u32,
    raise_index: u32,
    message: u32,
    message_len: u32,
) -> Function {
    // locals after the parameters: the lambda form has one more of those
    let locals = if matches!(key, SortKey::Lambda { .. }) {
        BYTES - CAPTURES
    } else {
        BYTES - LIST
    };
    let mut function = Function::new([(locals, ValType::I32)]);
    let f = &mut function;
    f.instruction(&Instruction::LocalGet(LIST));
    f.instruction(&Instruction::I32Load(AUX));
    f.instruction(&Instruction::LocalTee(COUNT));
    f.instruction(&Instruction::I32Const(MAX_SORT_ELEMENTS));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_raise(f, raise_index, message, message_len);
    f.instruction(&Instruction::End);
    // two regions; each pass merges from one into the other
    alloc_region(f, alloc_index, COUNT, FROM);
    alloc_region(f, alloc_index, COUNT, TO);
    f.instruction(&Instruction::LocalGet(FROM));
    f.instruction(&Instruction::LocalSet(DST));
    elements(f, LIST);
    f.instruction(&Instruction::LocalSet(SRC));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32Const(CELL_SHIFT));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(BYTES));
    emit_copy(f, DST, SRC, BYTES);

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(WIDTH));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(WIDTH));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));
    pass(f, key);
    // swap the regions and double the run width
    f.instruction(&Instruction::LocalGet(FROM));
    f.instruction(&Instruction::LocalGet(TO));
    f.instruction(&Instruction::LocalSet(FROM));
    f.instruction(&Instruction::LocalSet(TO));
    f.instruction(&Instruction::LocalGet(WIDTH));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(WIDTH));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    // `DEST` is free after the passes: it holds the result cell
    finish_list(f, alloc_index, COUNT, FROM, DEST);
    f.instruction(&Instruction::End);
    function
}

/// Merges every pair of adjacent runs of `WIDTH` cells from `FROM` into `TO`.
fn pass(f: &mut Function, key: SortKey) {
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(LO));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(LO));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));
    // mid = min(lo + width, count); hi = min(mid + width, count)
    run_end(f, LO, MID);
    run_end(f, MID, HI);
    f.instruction(&Instruction::LocalGet(LO));
    f.instruction(&Instruction::LocalTee(LEFT));
    f.instruction(&Instruction::LocalSet(OUT));
    f.instruction(&Instruction::LocalGet(MID));
    f.instruction(&Instruction::LocalSet(RIGHT));
    merge(f, key);
    f.instruction(&Instruction::LocalGet(HI));
    f.instruction(&Instruction::LocalSet(LO));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
}

/// `end = min(start + width, count)`.
fn run_end(f: &mut Function, start: u32, end: u32) {
    f.instruction(&Instruction::LocalGet(start));
    f.instruction(&Instruction::LocalGet(WIDTH));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(end));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::LocalGet(end));
    f.instruction(&Instruction::LocalGet(COUNT));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalSet(end));
}

/// Fills `TO[OUT..HI]` from the runs at `LEFT` (up to `MID`) and `RIGHT` (up to
/// `HI`), taking the right cell only when it is strictly less.
fn merge(f: &mut Function, key: SortKey) {
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(OUT));
    f.instruction(&Instruction::LocalGet(HI));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));
    element(f, FROM, LEFT);
    f.instruction(&Instruction::LocalSet(LEFT_CELL));
    element(f, FROM, RIGHT);
    f.instruction(&Instruction::LocalSet(RIGHT_CELL));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(TAKE_RIGHT));
    f.instruction(&Instruction::LocalGet(RIGHT));
    f.instruction(&Instruction::LocalGet(HI));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(LEFT));
    f.instruction(&Instruction::LocalGet(MID));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Else);
    less(f, key);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalSet(TAKE_RIGHT));
    f.instruction(&Instruction::End);

    element(f, TO, OUT);
    f.instruction(&Instruction::LocalSet(DEST));
    f.instruction(&Instruction::LocalGet(TAKE_RIGHT));
    f.instruction(&Instruction::If(BlockType::Empty));
    copy_cell(f, DEST, RIGHT_CELL);
    increment(f, RIGHT);
    f.instruction(&Instruction::Else);
    copy_cell(f, DEST, LEFT_CELL);
    increment(f, LEFT);
    f.instruction(&Instruction::End);
    increment(f, OUT);
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
}

/// Pushes 1 iff the right cell orders strictly before the left one.
fn less(f: &mut Function, key: SortKey) {
    match key {
        SortKey::Int => {
            for cell in [RIGHT_CELL, LEFT_CELL] {
                f.instruction(&Instruction::LocalGet(cell));
                f.instruction(&Instruction::I64Load(PAYLOAD));
            }
            f.instruction(&Instruction::I64LtS);
        }
        SortKey::Float => {
            // right < left, or left is NaN and right is not
            float(f, RIGHT_CELL);
            float(f, LEFT_CELL);
            f.instruction(&Instruction::F64Lt);
            float(f, LEFT_CELL);
            float(f, LEFT_CELL);
            f.instruction(&Instruction::F64Ne);
            float(f, RIGHT_CELL);
            float(f, RIGHT_CELL);
            f.instruction(&Instruction::F64Eq);
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::I32Or);
        }
        SortKey::Lambda { lambda, element } => {
            f.instruction(&Instruction::LocalGet(CAPTURES));
            load_value(f, RIGHT_CELL, element);
            load_value(f, LEFT_CELL, element);
            f.instruction(&Instruction::Call(lambda));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32LtS);
        }
        SortKey::Text(compare) => {
            f.instruction(&Instruction::LocalGet(RIGHT_CELL));
            f.instruction(&Instruction::LocalGet(LEFT_CELL));
            f.instruction(&Instruction::Call(compare));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32LtS);
        }
    }
}

fn float(f: &mut Function, cell: u32) {
    f.instruction(&Instruction::LocalGet(cell));
    f.instruction(&Instruction::I64Load(PAYLOAD));
    f.instruction(&Instruction::F64ReinterpretI64);
}

fn increment(f: &mut Function, local: u32) {
    f.instruction(&Instruction::LocalGet(local));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(local));
}

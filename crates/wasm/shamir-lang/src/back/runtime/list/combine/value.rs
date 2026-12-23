//! Moving a value of one shape between a 16-byte cell and a wasm local.

use wasm_encoder::{Function, Instruction, ValType};

use super::super::region::{copy_cell, PAYLOAD, TAG};
use crate::back::ir::ValueShape;

const TAG_BOOL: i32 = 2;
const TAG_INT: i32 = 4;
const TAG_F64: i32 = 5;

/// The wasm type of a lambda argument or result of this shape.
pub(super) fn val_type(shape: ValueShape) -> ValType {
    match shape {
        ValueShape::I64 => ValType::I64,
        ValueShape::F64 => ValType::F64,
        ValueShape::I32 | ValueShape::Bool | ValueShape::Cell => ValType::I32,
    }
}

/// Pushes the value of the cell at the address in `cell`; a `Cell` value is
/// that address.
pub(in crate::back::runtime::list) fn load_value(
    function: &mut Function,
    cell: u32,
    shape: ValueShape,
) {
    function.instruction(&Instruction::LocalGet(cell));
    if shape == ValueShape::Cell {
        return;
    }
    function.instruction(&Instruction::I64Load(PAYLOAD));
    match shape {
        ValueShape::I32 | ValueShape::Bool => {
            function.instruction(&Instruction::I32WrapI64);
        }
        ValueShape::F64 => {
            function.instruction(&Instruction::F64ReinterpretI64);
        }
        ValueShape::I64 | ValueShape::Cell => {}
    }
}

/// Writes the value in `value` into the zeroed cell at the address in `cell`;
/// a `Cell` value is copied.
pub(super) fn store_value(function: &mut Function, cell: u32, value: u32, shape: ValueShape) {
    let tag = match shape {
        ValueShape::Cell => {
            copy_cell(function, cell, value);
            return;
        }
        ValueShape::Bool => TAG_BOOL,
        ValueShape::I32 | ValueShape::I64 => TAG_INT,
        ValueShape::F64 => TAG_F64,
    };
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Const(tag));
    function.instruction(&Instruction::I32Store(TAG));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(value));
    match shape {
        ValueShape::I32 => {
            function.instruction(&Instruction::I64ExtendI32S);
        }
        ValueShape::Bool => {
            function.instruction(&Instruction::I64ExtendI32U);
        }
        ValueShape::F64 => {
            function.instruction(&Instruction::I64ReinterpretF64);
        }
        ValueShape::I64 | ValueShape::Cell => {}
    }
    function.instruction(&Instruction::I64Store(PAYLOAD));
}

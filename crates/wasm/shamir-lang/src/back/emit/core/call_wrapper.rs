//! M1 runtime `shamir_call` wrapper emission, split out of `abi.rs` so the
//! compiled-module scalar wrapper stays under the per-file bound. The M1
//! wrapper decodes the root envelope and re-encodes it verbatim: decode and
//! encode both read the context key mode stored below.

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use super::abi::{store_offset, NullCell, WrapperBases, WASM_PAGE_BYTES};
use crate::back::runtime::CONTEXT_KEY_MODE_OFFSET;

pub(crate) fn emit_call_wrapper(
    decode_index: u32,
    encode_index: u32,
    alloc_index: u32,
    raise_index: u32,
    bases: WrapperBases,
    null_cell: NullCell,
    key_mode: i32,
) -> Function {
    let mut function = Function::new([(4, ValType::I32)]);
    // memory_bytes = memory.size * 64 KiB (local 2)
    function.instruction(&Instruction::MemorySize(0));
    function.instruction(&Instruction::I32Const(WASM_PAGE_BYTES as i32));
    function.instruction(&Instruction::I32Mul);
    function.instruction(&Instruction::LocalSet(2));
    // input pointer/length signed checks
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32LtS);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::Unreachable);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32LtS);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::Unreachable);
    function.instruction(&Instruction::End);
    // wrap-free end = ptr + len (local 3), bounded by memory_bytes
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalTee(3));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32LtU);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::Unreachable);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(3));
    function.instruction(&Instruction::LocalGet(2));
    function.instruction(&Instruction::I32GtU);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::Unreachable);
    function.instruction(&Instruction::End);
    // second-call guard: a re-entry with call_state set raises kind 4
    // ("reentry", 7 ASCII bytes packed into one I64Store) and never returns;
    // the flag is set only after every early exit is passed
    function.instruction(&Instruction::GlobalGet(1));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    {
        let message = b"reentry";
        let mut packed = [0u8; 8];
        packed[..message.len()].copy_from_slice(message);
        function.instruction(&Instruction::I32Const(bases.scratch as i32));
        function.instruction(&Instruction::I64Const(i64::from_le_bytes(packed)));
        function.instruction(&Instruction::I64Store(store_offset(0)));
    }
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::I32Const(7));
    function.instruction(&Instruction::Call(raise_index));
    function.instruction(&Instruction::Unreachable);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::GlobalSet(1));
    // context base (local 4) and zeroed header; the frame stack base stored
    // in the context sits CONTEXT_HEADER_BYTES above so frame 0 stays clear
    // of the header (the encoder reads the root cell pointer from it)
    function.instruction(&Instruction::I32Const(bases.context as i32));
    function.instruction(&Instruction::LocalSet(4));
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Const(
        crate::back::runtime::CONTEXT_RESERVED_OFFSET as i32,
    ));
    function.instruction(&Instruction::MemoryFill(0));
    // input pointer/length
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Store(store_offset(
        crate::back::runtime::CONTEXT_INPUT_PTR_OFFSET,
    )));
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Store(store_offset(
        crate::back::runtime::CONTEXT_INPUT_LEN_OFFSET,
    )));
    // frame/cell/scratch bases
    for (field_offset, value) in [
        (crate::back::runtime::CONTEXT_FRAME_BASE_OFFSET, bases.frame),
        (crate::back::runtime::CONTEXT_CELL_BASE_OFFSET, bases.cell),
        (crate::back::runtime::CONTEXT_SCRATCH_OFFSET, bases.scratch),
        (
            crate::back::runtime::CONTEXT_OUTPUT_CAP_OFFSET,
            bases.output_cap,
        ),
    ] {
        function.instruction(&Instruction::LocalGet(4));
        function.instruction(&Instruction::I32Const(value as i32));
        function.instruction(&Instruction::I32Store(store_offset(field_offset)));
    }
    // key mode above the zero-filled prefix; decode reads it per map.
    // A fresh invocation starts with no guest dictionary state.
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::I32Const(key_mode));
    function.instruction(&Instruction::I32Store(store_offset(
        CONTEXT_KEY_MODE_OFFSET,
    )));
    // protocol/document modules keep raw-vector input order; record modules
    // canonical-sort map keys
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::I32Const(u32::from(key_mode != 0) as i32));
    function.instruction(&Instruction::I32Store(store_offset(
        crate::back::runtime::CONTEXT_KEEP_ORDER_OFFSET,
    )));
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Store(store_offset(
        crate::back::runtime::CONTEXT_DICTIONARY_STATE_OFFSET,
    )));
    // null cell at the cell base (tag/aux/payload from the runtime codec)
    function.instruction(&Instruction::I32Const(bases.cell as i32));
    function.instruction(&Instruction::I32Const(null_cell.tag));
    function.instruction(&Instruction::I32Store(store_offset(0)));
    function.instruction(&Instruction::I32Const(bases.cell as i32));
    function.instruction(&Instruction::I32Const(null_cell.aux));
    function.instruction(&Instruction::I32Store(store_offset(4)));
    function.instruction(&Instruction::I32Const(bases.cell as i32));
    function.instruction(&Instruction::I64Const(null_cell.payload));
    function.instruction(&Instruction::I64Store(store_offset(8)));
    // decode the root envelope; codec rejections raise kind 3 and never return
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::Call(decode_index));
    // allocate the output buffer sized by the validated output cap; the same
    // byte count is stored as the context capacity the encoder budget reads
    function.instruction(&Instruction::I32Const(
        i32::try_from(bases.output_cap).expect("output cap fits i32"),
    ));
    function.instruction(&Instruction::Call(alloc_index));
    function.instruction(&Instruction::LocalSet(5));
    // record the output pointer and a zero length before encoding
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::LocalGet(5));
    function.instruction(&Instruction::I32Store(store_offset(
        crate::back::runtime::CONTEXT_OUTPUT_PTR_OFFSET,
    )));
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Store(store_offset(
        crate::back::runtime::CONTEXT_OUTPUT_LEN_OFFSET,
    )));
    // encode the decoded root cell into the output buffer
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::Call(encode_index));
    // result = (ptr << 32) | len, both read back from the context
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::I32Load(store_offset(
        crate::back::runtime::CONTEXT_OUTPUT_PTR_OFFSET,
    )));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Const(32));
    function.instruction(&Instruction::I64Shl);
    function.instruction(&Instruction::LocalGet(4));
    function.instruction(&Instruction::I32Load(store_offset(
        crate::back::runtime::CONTEXT_OUTPUT_LEN_OFFSET,
    )));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Or);
    function.instruction(&Instruction::End);
    function
}

//! Pre-encoded operand cell emitter: cell tag 10 carries raw MessagePack
//! FilterValue payload bytes (aux = length, payload low = heap pointer) that
//! the encoder wraps in the shortest EXT header with type +1. Emitted for
//! every encoder mode, outside the record gate.

use wasm_encoder::{BlockType, Function, Instruction};

use super::super::decode::FAIL_STR;
use super::{
    append_const, append_len_be, budget_blob, cap32, emit_name_bytes, ic, lg, st, EncodeEmit,
    L_AUX, L_LEN, L_PAYLOAD, L_PTR, L_TAG, TAG_PRE_ENCODED,
};

/// Emits the pre-encoded dispatch branch inside an open dispatch Block; the
/// branch exits the Block with `Br exit_depth` like the other leaves.
pub(super) fn emit_pre_encoded(function: &mut Function, params: &EncodeEmit, exit_depth: u32) {
    lg(function, L_TAG);
    ic(function, TAG_PRE_ENCODED);
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    lg(function, L_AUX);
    st(function, L_LEN);
    lg(function, L_PAYLOAD);
    function.instruction(&Instruction::I32WrapI64);
    st(function, L_PTR);
    // mirror `emit_blob`'s string-cap re-check
    lg(function, L_LEN);
    ic(function, cap32(params.caps.string_bytes));
    function.instruction(&Instruction::I32GtU);
    function.instruction(&Instruction::If(BlockType::Empty));
    super::reject_sequence(function, params, FAIL_STR);
    function.instruction(&Instruction::End);
    // worst-case header charge: marker + 4 length bytes + type byte
    budget_blob(function, params, 6);
    emit_ext_header(
        function,
        params,
        &[(1, 0xd4), (2, 0xd5), (4, 0xd6), (8, 0xd7), (16, 0xd8)],
    );
    append_const(function, params, 0x01); // ext type +1
                                          // payload copy, one append_byte call per byte
    emit_name_bytes(function, params);
    function.instruction(&Instruction::Br(exit_depth));
    function.instruction(&Instruction::End);
}

/// Emits the shortest EXT header for the payload length in `L_LEN` (type
/// byte appended by the caller): fixext1/2/4/8/16 for exact lengths 1, 2,
/// 4, 8, 16, else ext8/ext16/ext32 with a big-endian length.
fn emit_ext_header(function: &mut Function, params: &EncodeEmit, lens: &[(i32, i32)]) {
    if let Some(((len, marker), tail)) = lens.split_first() {
        lg(function, L_LEN);
        ic(function, *len);
        function.instruction(&Instruction::I32Eq);
        function.instruction(&Instruction::If(BlockType::Empty));
        append_const(function, params, *marker);
        function.instruction(&Instruction::Else);
        emit_ext_header(function, params, tail);
        function.instruction(&Instruction::End);
    } else {
        lg(function, L_LEN);
        ic(function, 256);
        function.instruction(&Instruction::I32LtU);
        function.instruction(&Instruction::If(BlockType::Empty));
        append_const(function, params, 0xc7);
        append_len_be(function, params, L_LEN, 1);
        function.instruction(&Instruction::Else);
        lg(function, L_LEN);
        ic(function, 65_536);
        function.instruction(&Instruction::I32LtU);
        function.instruction(&Instruction::If(BlockType::Empty));
        append_const(function, params, 0xc8);
        append_len_be(function, params, L_LEN, 2);
        function.instruction(&Instruction::Else);
        append_const(function, params, 0xc9);
        append_len_be(function, params, L_LEN, 4);
        function.instruction(&Instruction::End);
        function.instruction(&Instruction::End);
    }
}

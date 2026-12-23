//! Context-aware map-key validation for the guest decoder: the key cell
//! completed for an open map frame is checked against the key mode stored at
//! `CONTEXT_KEY_MODE_OFFSET` — RECORD (0) string keys, PROTOCOL (1)
//! unsigned integer markers, DOCUMENT (2) canonical `K(F)` BIN keys — and
//! signed integer markers reject in PROTOCOL mode at the opcode level.

use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::runtime::codec::frames::{
    CONTEXT_KEY_MODE_OFFSET, KEY_MODE_DOCUMENT, KEY_MODE_PROTOCOL,
};

use super::reject::{reject_sequence, FAIL_KEY};
use super::root::{
    byte_mem, mem32, DecodeEmit, L_DEST, L_ISKEY, L_LEN, L_PAYLOAD, L_PTR, L_SCAN, L_TMP,
    TAG_BYTES, TAG_I64, TAG_STRING,
};

/// Rejects when the current element is a map key in PROTOCOL mode and the
/// just-fetched opcode is a signed integer marker (`d0..=d3` or negative
/// fixint): the protocol grammar admits only the unsigned marker family,
/// even when the signed value decodes to a mathematically positive number.
/// Signed markers as ordinary non-key values stay accepted; document and
/// record keys carrying them reject at key completion instead.
pub(super) fn reject_signed_protocol_key(function: &mut Function, params: &DecodeEmit) {
    macro_rules! i {
        ($op:ident $(, $arg:expr)?) => { function.instruction(&Instruction::$op $(($arg))?); };
    }
    macro_rules! fail {
        ($code:expr) => {
            reject_sequence(function, params, $code);
        };
    }
    i!(LocalGet, L_ISKEY);
    i!(I32Eqz);
    i!(If, BlockType::Empty);
    i!(Else);
    i!(LocalGet, 0);
    i!(I32Load, mem32(CONTEXT_KEY_MODE_OFFSET));
    i!(I32Const, KEY_MODE_PROTOCOL);
    i!(I32Eq);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    i!(End);
}

/// Validates the just-completed map key cell against the context key mode
/// stored at `CONTEXT_KEY_MODE_OFFSET`: RECORD (0) admits only string cells,
/// PROTOCOL (1) only integer cells (uint64 above `i64::MAX` and signed
/// markers already rejected at dispatch), DOCUMENT (2) only BIN cells
/// carrying a canonical nonzero `K(F)` field id in the minimal 1/2/4/8-byte
/// width. Everything else rejects with `FAIL_KEY`. Scratch uses only
/// existing locals (`L_LEN` mode, `L_SCAN` width, `L_PTR` payload pointer,
/// `L_PAYLOAD` id value), all dead past this point until the dup scan.
pub(super) fn validate_map_key(function: &mut Function, params: &DecodeEmit) {
    let le_load = |offset: u32| MemArg {
        offset: u64::from(offset),
        align: 3,
        memory_index: 0,
    };
    macro_rules! i {
        ($op:ident $(, $arg:expr)?) => { function.instruction(&Instruction::$op $(($arg))?); };
    }
    macro_rules! fail {
        ($code:expr) => {
            reject_sequence(function, params, $code);
        };
    }
    i!(LocalGet, L_DEST);
    i!(I32Load, mem32(0));
    i!(LocalSet, L_TMP);
    i!(LocalGet, 0);
    i!(I32Load, mem32(CONTEXT_KEY_MODE_OFFSET));
    i!(LocalSet, L_LEN);
    // PROTOCOL: only an integer key cell survives
    i!(LocalGet, L_LEN);
    i!(I32Const, KEY_MODE_PROTOCOL);
    i!(I32Eq);
    i!(If, BlockType::Empty);
    i!(LocalGet, L_TMP);
    i!(I32Const, TAG_I64);
    i!(I32Ne);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    i!(Else);
    i!(LocalGet, L_LEN);
    i!(I32Const, KEY_MODE_DOCUMENT);
    i!(I32Eq);
    i!(If, BlockType::Empty);
    // DOCUMENT: only a BIN key cell with a canonical K(F) payload
    i!(LocalGet, L_TMP);
    i!(I32Const, TAG_BYTES);
    i!(I32Ne);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    // width = aux, payload pointer = low 32 bits of the cell payload
    i!(LocalGet, L_DEST);
    i!(I32Load, mem32(4));
    i!(LocalSet, L_SCAN);
    i!(LocalGet, L_DEST);
    i!(I32Load, mem32(8));
    i!(LocalSet, L_PTR);
    // the width must be exactly 1, 2, 4 or 8
    i!(LocalGet, L_SCAN);
    i!(I32Const, 1);
    i!(I32Eq);
    i!(LocalGet, L_SCAN);
    i!(I32Const, 2);
    i!(I32Eq);
    i!(I32Or);
    i!(LocalGet, L_SCAN);
    i!(I32Const, 4);
    i!(I32Eq);
    i!(I32Or);
    i!(LocalGet, L_SCAN);
    i!(I32Const, 8);
    i!(I32Eq);
    i!(I32Or);
    i!(I32Eqz);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    // little-endian id read by width
    i!(LocalGet, L_SCAN);
    i!(I32Const, 1);
    i!(I32Eq);
    i!(If, BlockType::Result(ValType::I64));
    i!(LocalGet, L_PTR);
    i!(I64Load8U, byte_mem());
    i!(Else);
    i!(LocalGet, L_SCAN);
    i!(I32Const, 2);
    i!(I32Eq);
    i!(If, BlockType::Result(ValType::I64));
    i!(LocalGet, L_PTR);
    i!(
        I64Load16U,
        MemArg {
            offset: 0,
            align: 1,
            memory_index: 0
        }
    );
    i!(Else);
    i!(LocalGet, L_SCAN);
    i!(I32Const, 4);
    i!(I32Eq);
    i!(If, BlockType::Result(ValType::I64));
    i!(LocalGet, L_PTR);
    i!(
        I64Load32U,
        MemArg {
            offset: 0,
            align: 2,
            memory_index: 0
        }
    );
    i!(Else);
    i!(LocalGet, L_PTR);
    i!(I64Load, le_load(0));
    i!(End);
    i!(End);
    i!(End);
    i!(LocalSet, L_PAYLOAD);
    // the id must be nonzero
    i!(LocalGet, L_PAYLOAD);
    i!(I64Const, 0);
    i!(I64Eq);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    // canonical minimal width: 2 needs an id above 0xff, 4 above 0xffff,
    // 8 above 0xffff_ffff (width 1 covers every nonzero byte value)
    i!(LocalGet, L_SCAN);
    i!(I32Const, 2);
    i!(I32Eq);
    i!(If, BlockType::Empty);
    i!(LocalGet, L_PAYLOAD);
    i!(I64Const, 0xff);
    i!(I64GtU);
    i!(I32Eqz);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    i!(End);
    i!(LocalGet, L_SCAN);
    i!(I32Const, 4);
    i!(I32Eq);
    i!(If, BlockType::Empty);
    i!(LocalGet, L_PAYLOAD);
    i!(I64Const, 0xffff);
    i!(I64GtU);
    i!(I32Eqz);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    i!(End);
    i!(LocalGet, L_SCAN);
    i!(I32Const, 8);
    i!(I32Eq);
    i!(If, BlockType::Empty);
    i!(LocalGet, L_PAYLOAD);
    i!(I64Const, 0xffff_ffff);
    i!(I64GtU);
    i!(I32Eqz);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    i!(End);
    i!(Else);
    // RECORD (default mode 0): only a string key cell
    i!(LocalGet, L_TMP);
    i!(I32Const, TAG_STRING);
    i!(I32Ne);
    i!(If, BlockType::Empty);
    fail!(FAIL_KEY);
    i!(End);
    i!(End);
    i!(End);
}

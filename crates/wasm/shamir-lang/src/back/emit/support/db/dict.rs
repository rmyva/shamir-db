//! Guest dictionary and batch alias lookup helpers: they maintain the
//! in-memory `DictionarySnapshot` merge state (context offset 68) and resolve
//! field names to published FieldIds through the `db_dictionary`,
//! `db_touch_fields` and `db_refresh` host imports.
//!
//! Every failure path raises error kind 2 with the shared
//! `field resolution failed` message. Dictionary state block layout (40
//! bytes): `+0` entries pointer, `+4` entry count, `+8` watermark i64,
//! `+16..32` Inc bytes, `+32` initialized flag.

use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::emit::core::module::{EmissionPlan, EmitError};
use crate::back::emit::support::db::implementation::emit_context_init;
use crate::back::runtime::{
    CONTEXT_DICTIONARY_STATE_OFFSET, CONTEXT_INPUT_LEN_OFFSET, CONTEXT_INPUT_PTR_OFFSET,
    CONTEXT_KEY_MODE_OFFSET, KEY_MODE_PROTOCOL,
};

/// Cell tags the helpers read (mirror `runtime::CellTag`).
const TAG_I64: i32 = 4;
const TAG_STRING: i32 = 6;
const TAG_BYTES: i32 = 7;
const TAG_LIST: i32 = 8;
const TAG_DYNAMIC_MAP: i32 = 14;
/// Snapshot member count (Inc, watermark, id/name pairs).
const SNAPSHOT_MEMBERS: i32 = 3;
/// Host import byte caps come from `RuntimeCaps::default()`.
const MAX_IMPORT_BYTES: i64 = 8 * 1_024 * 1_024;
/// Length of the shared kind-2 dictionary failure message.
const DICT_MSG_LEN: i32 = 23;
/// 16-byte cell size.
const CELL: i32 = 16;

fn mem32(offset: u32) -> MemArg {
    MemArg {
        offset: u64::from(offset),
        align: 2,
        memory_index: 0,
    }
}

fn mem64(offset: u32) -> MemArg {
    MemArg {
        offset: u64::from(offset),
        align: 3,
        memory_index: 0,
    }
}

fn mem8(offset: u32) -> MemArg {
    MemArg {
        offset: u64::from(offset),
        align: 0,
        memory_index: 0,
    }
}

fn store_i32(function: &mut Function, ctx: u32, offset: u32, value: i32) {
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Const(value));
    function.instruction(&Instruction::I32Store(mem32(offset)));
}

/// Kind-2 raise through the shared dictionary failure message + trap.
fn raise_dict(function: &mut Function, plan: &EmissionPlan) {
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Const(plan.msg_dict_error as i32));
    function.instruction(&Instruction::I32Const(DICT_MSG_LEN));
    function.instruction(&Instruction::Call(plan.raise_index));
    function.instruction(&Instruction::Unreachable);
}

/// Loads the dictionary state pointer (context offset 68) into a local.
fn load_state(function: &mut Function, ctx: u32, state_local: u32) {
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Load(mem32(
        CONTEXT_DICTIONARY_STATE_OFFSET,
    )));
    function.instruction(&Instruction::LocalSet(state_local));
}

/// Scans the dictionary state entries for the caller's name (params 0/1:
/// pointer and length); returns
/// the matching entry address with `Return` on a hit.
fn emit_entry_scan(
    function: &mut Function,
    plan: &EmissionPlan,
    entries_local: u32,
    count_local: u32,
    i_local: u32,
    entry_local: u32,
) {
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(i_local));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(i_local));
    function.instruction(&Instruction::LocalGet(count_local));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(entries_local));
    function.instruction(&Instruction::LocalGet(i_local));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(entry_local));
    // stored length equal and bytes equal -> hit
    function.instruction(&Instruction::LocalGet(entry_local));
    function.instruction(&Instruction::I32Load(mem32(8)));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(entry_local));
    function.instruction(&Instruction::I32Load(mem32(12)));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::Call(plan.compare_index));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(entry_local));
    function.instruction(&Instruction::I64Load(mem64(0)));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(i_local));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(i_local));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
}

/// Fetch passes before a reply that keeps growing is refused.
const FETCH_ATTEMPTS: i32 = 4;

/// Locals of one two-pass host reply fetch; `total` is i64, the rest i32.
#[derive(Clone, Copy)]
struct ReplyLocals {
    ptr: u32,
    len: u32,
    total: u32,
    attempts: u32,
}

/// Raises unless the import answered within `1..=MAX_IMPORT_BYTES`.
fn check_reply_total(function: &mut Function, plan: &EmissionPlan, total: u32) {
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::I64Const(0));
    function.instruction(&Instruction::I64LeS);
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::I64Const(MAX_IMPORT_BYTES));
    function.instruction(&Instruction::I64GtS);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(function, plan);
    function.instruction(&Instruction::End);
}

/// Probes the reply length, then fetches into a fresh heap buffer. The live
/// dictionary may grow between the passes, so a longer reply is fetched again,
/// at most `FETCH_ATTEMPTS` times. Leaves buffer and length in `ptr`/`len`.
fn emit_reply_fetch(
    function: &mut Function,
    plan: &EmissionPlan,
    import: u32,
    locals: ReplyLocals,
    push_args: impl Fn(&mut Function),
) {
    let ReplyLocals {
        ptr,
        len,
        total,
        attempts,
    } = locals;
    push_args(function);
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::Call(import));
    function.instruction(&Instruction::LocalSet(total));
    check_reply_total(function, plan, total);
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(attempts));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalTee(len));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(ptr));
    push_args(function);
    function.instruction(&Instruction::LocalGet(ptr));
    function.instruction(&Instruction::LocalGet(len));
    function.instruction(&Instruction::Call(import));
    function.instruction(&Instruction::LocalSet(total));
    check_reply_total(function, plan, total);
    // the whole reply fitted
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::LocalGet(len));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64LeU);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(len));
    function.instruction(&Instruction::Br(2));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(attempts));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalTee(attempts));
    function.instruction(&Instruction::I32Const(FETCH_ATTEMPTS));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
}

/// `(unused i32) -> ()`: lazily fetches and merges the dictionary snapshot,
/// storing the state block pointer at context offset 68.
pub(crate) fn emit_dict_ensure_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let import = plan
        .dict_import_dictionary
        .ok_or(EmitError::Internal("missing db_dictionary import"))?;
    let merge = plan
        .dict_merge_index
        .ok_or(EmitError::Internal("missing dict merge helper"))?;
    let (state, len_i32, ptr) = (1, 3, 4);
    let len_i64 = 5; // the single i64 local, after the i32 locals
    let mut function = Function::new([(4, ValType::I32), (1, ValType::I64)]);
    load_state(&mut function, ctx, state);
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    let locals = ReplyLocals {
        ptr,
        len: len_i32,
        total: len_i64,
        attempts: 2,
    };
    emit_reply_fetch(&mut function, plan, import, locals, |_| {});
    // merge stores the state pointer at context offset 68
    function.instruction(&Instruction::LocalGet(ptr));
    function.instruction(&Instruction::LocalGet(len_i32));
    function.instruction(&Instruction::Call(merge));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(payload ptr, payload len) -> ()`: decodes a `DictionarySnapshot`
/// payload (protocol key mode) and merges it into the in-memory dictionary
/// state, maintaining the id/name bijection.
pub(crate) fn emit_dict_merge_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let find = plan
        .dynmap_find_int_index
        .ok_or(EmitError::Internal("missing int map finder"))?;
    let (state, inc_cell, pairs_cell, pair_count, items_base, i, cell, region) =
        (2, 3, 4, 5, 6, 7, 8, 9);
    let (entries_old, count_old, entries_new, total, name_len, name_ptr) = (10, 11, 12, 13, 14, 15);
    let (j, entry, conflict) = (16, 17, 18);
    let (stored_len, stored_ptr) = (20, 21);
    let num = 23; // the single i64 local: watermark, then entry id
    let mut function = Function::new([(21, ValType::I32), (1, ValType::I64)]);

    // decode the snapshot with the decoder in protocol key mode
    emit_context_init(&mut function, &bases, bases.output_cap);
    store_i32(
        &mut function,
        ctx,
        CONTEXT_KEY_MODE_OFFSET,
        KEY_MODE_PROTOCOL,
    );
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_PTR_OFFSET)));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_LEN_OFFSET)));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::Call(plan.decode_index));
    // root snapshot map: exactly three members
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_DYNAMIC_MAP));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Const(SNAPSHOT_MEMBERS));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    // member 1: Inc (16 BYTES)
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(inc_cell));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(inc_cell));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_BYTES));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::LocalGet(inc_cell));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    // member 2: watermark (I64, non-negative by decoder contract)
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(cell));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_I64));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalSet(num));
    // member 3: id/name pairs (LIST of 2-cell LISTs)
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::I32Const(3));
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(pairs_cell));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(pairs_cell));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_LIST));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(pairs_cell));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(pair_count));
    function.instruction(&Instruction::LocalGet(pairs_cell));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(items_base));
    // lazy 40-byte state block
    load_state(&mut function, ctx, state);
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(40));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalTee(state));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Const(40));
    function.instruction(&Instruction::MemoryFill(0));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Store(mem32(
        CONTEXT_DICTIONARY_STATE_OFFSET,
    )));
    function.instruction(&Instruction::End);
    // Inc/watermark commit: first use copies the Inc, later uses must match
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(32)));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    // copy the 16 Inc bytes into state+16
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalGet(inc_cell));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Store(mem32(32)));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::LocalGet(num));
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::Else);
    // Inc must be identical and the watermark monotonic
    function.instruction(&Instruction::LocalGet(inc_cell));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.compare_index));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(num));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64GeU);
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::LocalGet(num));
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::End);
    // merge the pairs, keeping the id/name bijection
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(entries_old));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalTee(count_old));
    function.instruction(&Instruction::LocalGet(pair_count));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(entries_new));
    function.instruction(&Instruction::LocalGet(count_old));
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(entries_new));
    function.instruction(&Instruction::LocalGet(entries_old));
    function.instruction(&Instruction::LocalGet(count_old));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(count_old));
    function.instruction(&Instruction::LocalSet(total));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(i));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::LocalGet(pair_count));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    // item = LIST of exactly two cells
    function.instruction(&Instruction::LocalGet(items_base));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalTee(cell));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_LIST));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(region));
    // element 0: id cell (I64 > 0)
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_I64));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalTee(num));
    function.instruction(&Instruction::I64Const(0));
    function.instruction(&Instruction::I64LeS);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    // element 1: name cell (STRING)
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalTee(cell));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_STRING));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(name_len));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(name_ptr));
    // scan the (growing) entries for conflicts
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(conflict));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(j));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(j));
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(entries_new));
    function.instruction(&Instruction::LocalGet(j));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(entry));
    // same id: bytes must match (then skip the pair) or the merge fails
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I64Load(mem64(0)));
    function.instruction(&Instruction::LocalGet(num));
    function.instruction(&Instruction::I64Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I32Load(mem32(8)));
    function.instruction(&Instruction::LocalSet(stored_len));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I32Load(mem32(12)));
    function.instruction(&Instruction::LocalSet(stored_ptr));
    function.instruction(&Instruction::LocalGet(stored_len));
    function.instruction(&Instruction::LocalGet(name_len));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::LocalGet(stored_ptr));
    function.instruction(&Instruction::LocalGet(stored_len));
    function.instruction(&Instruction::LocalGet(name_ptr));
    function.instruction(&Instruction::LocalGet(name_len));
    function.instruction(&Instruction::Call(plan.compare_index));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::LocalSet(conflict));
    function.instruction(&Instruction::Br(2));
    function.instruction(&Instruction::End);
    // different id with the same name breaks the bijection
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I32Load(mem32(8)));
    function.instruction(&Instruction::LocalSet(stored_len));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I64Load(mem64(0)));
    function.instruction(&Instruction::LocalGet(num));
    function.instruction(&Instruction::I64Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(stored_len));
    function.instruction(&Instruction::LocalGet(name_len));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I32Load(mem32(12)));
    function.instruction(&Instruction::LocalGet(stored_len));
    function.instruction(&Instruction::LocalGet(name_ptr));
    function.instruction(&Instruction::LocalGet(name_len));
    function.instruction(&Instruction::Call(plan.compare_index));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(j));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(j));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    // append the fresh pair when no conflict was seen
    function.instruction(&Instruction::LocalGet(conflict));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(entries_new));
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(entry));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::LocalGet(num));
    function.instruction(&Instruction::I64Store(mem64(0)));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::LocalGet(name_len));
    function.instruction(&Instruction::I32Store(mem32(8)));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::LocalGet(name_ptr));
    function.instruction(&Instruction::I32Store(mem32(12)));
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(total));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(i));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    // store the merged entries back (watermark and Inc were committed above)
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::LocalGet(entries_new));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::LocalGet(total));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(name ptr, name len) -> FieldId i64`: dictionary lookup; a miss touches
/// the host dictionary, merges the reply and rescans.
pub(crate) fn emit_dict_resolve_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let ensure = plan
        .dict_ensure_index
        .ok_or(EmitError::Internal("missing dict ensure helper"))?;
    let touch = plan
        .dict_import_touch
        .ok_or(EmitError::Internal("missing db_touch_fields import"))?;
    let merge = plan
        .dict_merge_index
        .ok_or(EmitError::Internal("missing dict merge helper"))?;
    let (state, entries, count, i, entry, hdr, blob, reply, rlen) = (2, 3, 4, 5, 6, 7, 8, 9, 10);
    let old_count = 11;
    let (reply_len, held_mark) = (13, 14); // i64 locals
    let mut function = Function::new([(11, ValType::I32), (2, ValType::I64)]);
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::Call(ensure));
    load_state(&mut function, ctx, state);
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(entries));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(count));
    emit_entry_scan(&mut function, plan, entries, count, i, entry);
    // miss: build a one-string MessagePack array blob on the heap
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Const(32));
    function.instruction(&Instruction::I32LtU);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Const(256));
    function.instruction(&Instruction::I32LtU);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Const(65536));
    function.instruction(&Instruction::I32LtU);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    function.instruction(&Instruction::I32Const(3));
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalTee(hdr));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    // blob = [0x91][string header][name bytes]
    function.instruction(&Instruction::LocalGet(hdr));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(blob));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::I32Const(0x91));
    function.instruction(&Instruction::I32Store8(mem8(0)));
    // fixstr 1-byte header for len < 32, 0xd9 + 1 byte < 256, 0xda + 2 BE bytes
    function.instruction(&Instruction::LocalGet(hdr));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::I32Const(0xa0));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::I32Store8(mem8(1)));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(hdr));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::I32Const(0xd9));
    function.instruction(&Instruction::I32Store8(mem8(1)));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Store8(mem8(2)));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(hdr));
    function.instruction(&Instruction::I32Const(3));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::I32Const(0xda));
    function.instruction(&Instruction::I32Store8(mem8(1)));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Const(8));
    function.instruction(&Instruction::I32ShrU);
    function.instruction(&Instruction::I32Store8(mem8(2)));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Const(255));
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::I32Store8(mem8(3)));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::LocalGet(hdr));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    let locals = ReplyLocals {
        ptr: reply,
        len: rlen,
        total: reply_len,
        attempts: 12,
    };
    emit_reply_fetch(&mut function, plan, touch, locals, |function| {
        function.instruction(&Instruction::LocalGet(blob));
        function.instruction(&Instruction::LocalGet(hdr));
        function.instruction(&Instruction::LocalGet(1));
        function.instruction(&Instruction::I32Add);
        function.instruction(&Instruction::I32Const(1));
        function.instruction(&Instruction::I32Add);
    });
    // a touch reply is sparse: it never moves the completeness watermark
    load_state(&mut function, ctx, state);
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalSet(held_mark));
    // a valid single-name touch reply adds exactly one binding
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::LocalSet(old_count));
    function.instruction(&Instruction::LocalGet(reply));
    function.instruction(&Instruction::LocalGet(rlen));
    function.instruction(&Instruction::Call(merge));
    // rescan the (possibly reallocated) entries
    load_state(&mut function, ctx, state);
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::LocalGet(held_mark));
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(entries));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalTee(count));
    function.instruction(&Instruction::LocalGet(old_count));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    emit_entry_scan(&mut function, plan, entries, count, i, entry);
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(FieldId i64) -> STRING name cell`: dictionary reverse lookup; a miss
/// refreshes from the host dictionary, merges and rescans.
pub(crate) fn emit_dict_name_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let ensure = plan
        .dict_ensure_index
        .ok_or(EmitError::Internal("missing dict ensure helper"))?;
    let refresh = plan
        .dict_import_refresh
        .ok_or(EmitError::Internal("missing db_refresh import"))?;
    let merge = plan
        .dict_merge_index
        .ok_or(EmitError::Internal("missing dict merge helper"))?;
    let (state, entries, count, i, entry, cell, nlen, nptr) = (1, 2, 3, 4, 5, 6, 7, 8);
    let reply_len = 9; // the single i64 local
    let mut function = Function::new([(8, ValType::I32), (1, ValType::I64)]);
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::Call(ensure));
    load_state(&mut function, ctx, state);
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(entries));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(count));
    // scan: id match builds a fresh heap STRING cell of the stored name
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(i));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(entries));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(entry));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I64Load(mem64(0)));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalTee(cell));
    function.instruction(&Instruction::I32Const(TAG_STRING));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I32Load(mem32(8)));
    function.instruction(&Instruction::LocalSet(nlen));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I32Load(mem32(12)));
    function.instruction(&Instruction::LocalSet(nptr));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(nlen));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(nptr));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(i));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    // miss: refresh with the state watermark, merge, rescan
    let locals = ReplyLocals {
        ptr: entry,
        len: cell,
        total: reply_len,
        attempts: nlen,
    };
    emit_reply_fetch(&mut function, plan, refresh, locals, |function| {
        function.instruction(&Instruction::LocalGet(state));
        function.instruction(&Instruction::I64Load(mem64(8)));
    });
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::Call(merge));
    load_state(&mut function, ctx, state);
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(entries));
    function.instruction(&Instruction::LocalGet(state));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(count));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(i));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(entries));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(entry));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I64Load(mem64(0)));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalTee(cell));
    function.instruction(&Instruction::I32Const(TAG_STRING));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I32Load(mem32(8)));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::LocalGet(entry));
    function.instruction(&Instruction::I32Load(mem32(12)));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(i));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    Ok(function)
}

// query_slot and batch_id helper emitters live in `doc.rs` (this file holds
// the dictionary state helpers within the per-file line budget).

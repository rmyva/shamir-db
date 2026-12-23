//! Numeric-wire response validation: skipped-guard, transaction-independent
//! statistic projection, `response_get` row decoding, and the document-tree
//! clone used by `response_rows` so dictionary refreshes cannot clobber cells
//! under traversal.

use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::emit::core::abi::WrapperBases;
use crate::back::emit::core::module::{static_address, EmissionPlan, EmitError};
use crate::back::emit::support::db::implementation::emit_context_init;
use crate::back::runtime::{
    CONTEXT_INPUT_LEN_OFFSET, CONTEXT_INPUT_PTR_OFFSET, CONTEXT_KEY_MODE_OFFSET, KEY_MODE_DOCUMENT,
    KEY_MODE_PROTOCOL,
};

const TAG_BOOL: i32 = 2;
const TAG_I64: i32 = 4;
const TAG_LIST: i32 = 8;
const TAG_DYNAMIC_MAP: i32 = 14;
const RESPONSE_TAG: i32 = 13;
const TAG_BYTES: i32 = 7;
/// Numeric key of the `Full` QueryRecord variant payload map.
const FULL_RECORD_PAYLOAD: i64 = 22;
const SKIPPED_MESSAGE: &[u8] = b"batch reference did not resolve to the expected scalar";
const SKIPPED_MESSAGE_LEN: i32 = SKIPPED_MESSAGE.len() as i32;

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

fn lg(function: &mut Function, local: u32) {
    function.instruction(&Instruction::LocalGet(local));
}
fn ic(function: &mut Function, value: i32) {
    function.instruction(&Instruction::I32Const(value));
}
fn st(function: &mut Function, local: u32, offset: u32, value: i32) {
    lg(function, local);
    ic(function, value);
    function.instruction(&Instruction::I32Store(mem32(offset)));
}
fn store_const(function: &mut Function, ctx: u32, offset: u32, value: i32) {
    ic(function, ctx as i32);
    ic(function, value);
    function.instruction(&Instruction::I32Store(mem32(offset)));
}
fn ld(function: &mut Function, src: u32, dst: u32, offset: u32) {
    lg(function, src);
    function.instruction(&Instruction::I32Load(mem32(offset)));
    function.instruction(&Instruction::LocalSet(dst));
}
fn load_low(function: &mut Function, src: u32, dst: u32) {
    lg(function, src);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(dst));
}
fn load_high(function: &mut Function, src: u32, dst: u32) {
    lg(function, src);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64Const(32));
    function.instruction(&Instruction::I64ShrU);
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(dst));
}
fn raise_kind2(function: &mut Function, plan: &EmissionPlan, message: u32, len: i32) {
    ic(function, 2);
    ic(function, message as i32);
    ic(function, len);
    function.instruction(&Instruction::Call(plan.raise_index));
    function.instruction(&Instruction::Unreachable);
}
fn raise_decode_error(function: &mut Function, plan: &EmissionPlan) {
    ic(function, 3);
    ic(function, plan.msg_arg as i32);
    ic(function, 3);
    function.instruction(&Instruction::Call(plan.raise_index));
    function.instruction(&Instruction::Unreachable);
}
fn require_tag(function: &mut Function, plan: &EmissionPlan, cell: u32, is_local: bool, tag: i32) {
    if is_local {
        lg(function, cell);
    } else {
        ic(function, cell as i32);
    }
    function.instruction(&Instruction::I32Load(mem32(0)));
    ic(function, tag);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(function, plan);
    function.instruction(&Instruction::End);
}
fn require_map(function: &mut Function, plan: &EmissionPlan, cell: u32, is_local: bool) {
    require_tag(function, plan, cell, is_local, TAG_DYNAMIC_MAP);
}
fn loop_open(function: &mut Function, i_local: u32, count_local: u32) {
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    lg(function, i_local);
    lg(function, count_local);
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
}
fn loop_step(function: &mut Function, i_local: u32) {
    lg(function, i_local);
    ic(function, 1);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(i_local));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
}

/// Appends the guarded-response kind-2 message; returns its address.
pub(crate) fn append_guard_keys(image: &mut Vec<u8>, limit: u64) -> Result<u32, EmitError> {
    append_static_bytes(image, SKIPPED_MESSAGE, limit)
}

fn append_static_bytes(image: &mut Vec<u8>, bytes: &[u8], limit: u64) -> Result<u32, EmitError> {
    let offset = u64::try_from(image.len())
        .map_err(|_| EmitError::Internal("static image offset overflow"))?;
    let observed = offset
        .checked_add(bytes.len() as u64)
        .ok_or(EmitError::Internal("static image length overflow"))?;
    if observed > limit {
        return Err(EmitError::LimitExceeded {
            code: "B001",
            limit,
            observed,
        });
    }
    let address = static_address(offset)?;
    image.extend_from_slice(bytes);
    Ok(address)
}

/// Decodes the protocol-mode response payload of `response_local` into the
/// scratch cell and requires the root to be a dynamic map.
fn decode_response_root(
    function: &mut Function,
    plan: &EmissionPlan,
    bases: &WrapperBases,
    ctx: u32,
    response_local: u32,
) {
    emit_context_init(function, bases, bases.output_cap);
    store_const(function, ctx, CONTEXT_KEY_MODE_OFFSET, KEY_MODE_PROTOCOL);
    ic(function, ctx as i32);
    lg(function, response_local);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_PTR_OFFSET)));
    ic(function, ctx as i32);
    lg(function, response_local);
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_LEN_OFFSET)));
    ic(function, ctx as i32);
    function.instruction(&Instruction::Call(plan.decode_index));
    require_map(function, plan, bases.scratch, false);
}

/// Emits `(response cell) -> same response cell`, validating every batch
/// result entry and raising if a guarded result was skipped.
pub(crate) fn emit_response_skip_check_helper(
    plan: &EmissionPlan,
    find_index: u32,
) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let count: u32 = 1;
    let pairs: u32 = 2;
    let i: u32 = 3;
    let entry: u32 = 4;
    let skipped: u32 = 5;
    let mut function = Function::new([(5, ValType::I32)]);

    decode_response_root(&mut function, plan, &bases, ctx, 0);
    // results = root[{1}]
    ic(&mut function, bases.scratch as i32);
    ic(&mut function, 1);
    function.instruction(&Instruction::Call(find_index));
    function.instruction(&Instruction::LocalTee(entry));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    require_map(&mut function, plan, entry, true);
    // visit all results pairs: a present `skipped` field must be boolean and
    // false; true is the reference failure
    ld(&mut function, entry, count, 4);
    load_low(&mut function, entry, pairs);
    ic(&mut function, 0);
    function.instruction(&Instruction::LocalSet(i));
    loop_open(&mut function, i, count);
    lg(&mut function, pairs);
    lg(&mut function, i);
    ic(&mut function, 32);
    function.instruction(&Instruction::I32Mul);
    function.instruction(&Instruction::I32Add);
    ic(&mut function, 16);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(entry));
    require_map(&mut function, plan, entry, true);
    lg(&mut function, entry);
    ic(&mut function, 6);
    function.instruction(&Instruction::Call(find_index));
    function.instruction(&Instruction::LocalTee(skipped));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::Else);
    require_tag(&mut function, plan, skipped, true, TAG_BOOL);
    lg(&mut function, skipped);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64Eqz);
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_kind2(&mut function, plan, plan.msg_skipped, SKIPPED_MESSAGE_LEN);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    loop_step(&mut function, i);
    lg(&mut function, 0);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// Recursive `(cell ptr) -> fresh heap cell ptr` deep copy of a decoded
/// document tree (scalars, LISTs, DYNAMIC_MAPs); other tags are codec
/// failures (kind 3). Depth is bounded by the decoder's depth cap.
pub(crate) fn emit_clone_doc_tree_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let clone_doc = plan
        .clone_doc_index
        .ok_or(EmitError::Internal("missing clone doc helper"))?;
    let tag: u32 = 1;
    let count: u32 = 2;
    let base: u32 = 3;
    let i: u32 = 4;
    let region: u32 = 5;
    let child: u32 = 6;
    let cell: u32 = 7;
    let pair: u32 = 8;
    let mut function = Function::new([(8, ValType::I32)]);
    ld(&mut function, 0, tag, 0);
    // scalar leaves (tags 1..=7): a flat 16-byte copy
    lg(&mut function, tag);
    ic(&mut function, 1);
    function.instruction(&Instruction::I32Sub);
    ic(&mut function, 6);
    function.instruction(&Instruction::I32LeU);
    function.instruction(&Instruction::If(BlockType::Empty));
    ic(&mut function, 16);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(region));
    lg(&mut function, region);
    lg(&mut function, 0);
    ic(&mut function, 16);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    lg(&mut function, region);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    // LIST: clone every element into a fresh region
    lg(&mut function, tag);
    ic(&mut function, TAG_LIST);
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    ld(&mut function, 0, count, 4);
    load_low(&mut function, 0, base);
    lg(&mut function, count);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    ic(&mut function, 16);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(region));
    ic(&mut function, 0);
    function.instruction(&Instruction::LocalSet(i));
    loop_open(&mut function, i, count);
    lg(&mut function, base);
    lg(&mut function, i);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(clone_doc));
    function.instruction(&Instruction::LocalSet(child));
    lg(&mut function, region);
    lg(&mut function, i);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    lg(&mut function, child);
    ic(&mut function, 16);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    loop_step(&mut function, i);
    ic(&mut function, 16);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(cell));
    st(&mut function, cell, 0, TAG_LIST);
    lg(&mut function, cell);
    lg(&mut function, count);
    function.instruction(&Instruction::I32Store(mem32(4)));
    lg(&mut function, cell);
    lg(&mut function, region);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    lg(&mut function, cell);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    // DYNAMIC_MAP: clone every key/value pair into a fresh region
    lg(&mut function, tag);
    ic(&mut function, TAG_DYNAMIC_MAP);
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    ld(&mut function, 0, count, 4);
    load_low(&mut function, 0, base);
    lg(&mut function, count);
    ic(&mut function, 5);
    function.instruction(&Instruction::I32Shl);
    ic(&mut function, 32);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(region));
    ic(&mut function, 0);
    function.instruction(&Instruction::LocalSet(i));
    loop_open(&mut function, i, count);
    lg(&mut function, base);
    lg(&mut function, i);
    ic(&mut function, 5);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(pair));
    for (src_offset, dst_offset) in [(0u32, 0u32), (16, 16)] {
        lg(&mut function, pair);
        if src_offset != 0 {
            ic(&mut function, src_offset as i32);
            function.instruction(&Instruction::I32Add);
        }
        function.instruction(&Instruction::Call(clone_doc));
        function.instruction(&Instruction::LocalSet(child));
        lg(&mut function, region);
        lg(&mut function, i);
        ic(&mut function, 5);
        function.instruction(&Instruction::I32Shl);
        function.instruction(&Instruction::I32Add);
        if dst_offset != 0 {
            ic(&mut function, dst_offset as i32);
            function.instruction(&Instruction::I32Add);
        }
        lg(&mut function, child);
        ic(&mut function, 16);
        function.instruction(&Instruction::MemoryCopy {
            src_mem: 0,
            dst_mem: 0,
        });
    }
    loop_step(&mut function, i);
    ic(&mut function, 16);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(cell));
    st(&mut function, cell, 0, TAG_DYNAMIC_MAP);
    lg(&mut function, cell);
    lg(&mut function, count);
    function.instruction(&Instruction::I32Store(mem32(4)));
    lg(&mut function, cell);
    lg(&mut function, region);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    lg(&mut function, cell);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    // any other tag cannot appear in a decoded document
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(response cell, alias cell) -> i64? cell`: projects the response's
/// `records_scanned` statistic; a missing alias reads as null, malformed
/// metadata is a codec failure (kind 3).
pub(crate) fn emit_response_affected_helper(
    plan: &EmissionPlan,
    find: u32,
) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let alias_find = plan
        .alias_find_index
        .ok_or(EmitError::Internal("missing alias finder"))?;
    let alias_list: u32 = 2;
    let slot: u32 = 3;
    let results: u32 = 4;
    let entry: u32 = 5;
    let stats: u32 = 6;
    let scanned: u32 = 7;
    let result: u32 = 8;
    let val64: u32 = 10; // i64 (i32 slots 0..9, one spare)
    let mut function = Function::new([(8, ValType::I32), (1, ValType::I64)]);
    require_tag(&mut function, plan, 0, true, RESPONSE_TAG);
    load_high(&mut function, 0, alias_list);
    decode_response_root(&mut function, plan, &bases, ctx, 0);
    // results = root[{1}]
    ic(&mut function, bases.scratch as i32);
    ic(&mut function, 1);
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(results));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    require_map(&mut function, plan, results, true);
    // slot = alias registry index; miss reads as null; entry = results[slot]
    lg(&mut function, alias_list);
    lg(&mut function, 1);
    function.instruction(&Instruction::Call(alias_find));
    function.instruction(&Instruction::LocalTee(slot));
    ic(&mut function, 0);
    function.instruction(&Instruction::I32LtS);
    function.instruction(&Instruction::If(BlockType::Empty));
    ic(&mut function, bases.null as i32);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    lg(&mut function, results);
    lg(&mut function, slot);
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(entry));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    ic(&mut function, bases.null as i32);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    require_map(&mut function, plan, entry, true);
    // stats = entry[{2}], scanned = stats[{1}] must be a non-negative I64
    lg(&mut function, entry);
    ic(&mut function, 2);
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(stats));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    require_map(&mut function, plan, stats, true);
    lg(&mut function, stats);
    ic(&mut function, 1);
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(scanned));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    require_tag(&mut function, plan, scanned, true, TAG_I64);
    lg(&mut function, scanned);
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    lg(&mut function, scanned);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalTee(val64));
    function.instruction(&Instruction::I64Const(0));
    function.instruction(&Instruction::I64LtS);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    ic(&mut function, 16);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(result));
    st(&mut function, result, 0, TAG_I64);
    st(&mut function, result, 4, 0);
    lg(&mut function, result);
    lg(&mut function, val64);
    function.instruction(&Instruction::I64Store(mem64(8)));
    lg(&mut function, result);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `find(map cell, int key) -> value cell or 0` returning the null cell on
/// a miss (`lt_zero` selects the signed `< 0` test used by the alias finder).
fn find_or_null(
    function: &mut Function,
    find: u32,
    map_local: u32,
    key_local: u32,
    result_local: u32,
    null_addr: u32,
    lt_zero: bool,
) {
    lg(function, map_local);
    lg(function, key_local);
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(result_local));
    if lt_zero {
        ic(function, 0);
        function.instruction(&Instruction::I32LtS);
    } else {
        function.instruction(&Instruction::I32Eqz);
    }
    function.instruction(&Instruction::If(BlockType::Empty));
    ic(function, null_addr as i32);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
}

/// `find(map cell, int key) -> value cell or 0` with a decode-error raise on
/// a miss; `is_local` selects a local map cell versus a constant address.
fn find_or_raise(
    function: &mut Function,
    plan: &EmissionPlan,
    find: u32,
    map: u32,
    is_local: bool,
    key: u32,
    result_local: u32,
) {
    if is_local {
        lg(function, map);
    } else {
        ic(function, map as i32);
    }
    ic(function, key as i32);
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(result_local));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(function, plan);
    function.instruction(&Instruction::End);
}

/// `(response cell, alias cell) -> records LIST cell or the null cell`:
/// decodes the protocol reply, resolves the alias slot and converts every
/// decoded Full row's document BIN through the guest dictionary into named
/// record maps; a missing alias reads as null, any malformed shape is a
/// codec failure (kind 3).
pub(crate) fn emit_response_get_helper(
    plan: &EmissionPlan,
    find_index: u32,
) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let clone_doc = plan
        .clone_doc_index
        .ok_or(EmitError::Internal("missing clone doc helper"))?;
    let convert_doc = plan
        .convert_doc_index
        .ok_or(EmitError::Internal("missing convert doc helper"))?;
    let alias_find = plan
        .alias_find_index
        .ok_or(EmitError::Internal("missing alias finder"))?;
    let alias_list: u32 = 2;
    let slot: u32 = 3;
    let results: u32 = 4;
    let entry: u32 = 5;
    let records: u32 = 6;
    let records_base: u32 = 7;
    let count: u32 = 8;
    let i: u32 = 9;
    let row_cell: u32 = 10;
    let row_pairs: u32 = 11;
    let tmp: u32 = 12;
    let bin_cell: u32 = 13;
    let bin_ptr: u32 = 14;
    let bin_len: u32 = 15;
    let row_bins: u32 = 16;
    let out_rows: u32 = 17;
    let cloned: u32 = 18;
    let named: u32 = 19;
    let key64: u32 = 20; // i64
    let mut function = Function::new([(18, ValType::I32), (1, ValType::I64)]);
    // response envelope: aux = byte length, payload low = ptr, high = alias
    require_tag(&mut function, plan, 0, true, RESPONSE_TAG);
    load_high(&mut function, 0, alias_list);
    decode_response_root(&mut function, plan, &bases, ctx, 0);
    // results = root[{1}]
    find_or_raise(
        &mut function,
        plan,
        find_index,
        bases.scratch,
        false,
        1,
        results,
    );
    require_map(&mut function, plan, results, true);
    // slot = alias registry index; miss reads as null; entry = results[slot]
    find_or_null(
        &mut function,
        alias_find,
        alias_list,
        1,
        slot,
        bases.null,
        true,
    );
    find_or_null(
        &mut function,
        find_index,
        results,
        slot,
        entry,
        bases.null,
        false,
    );
    require_map(&mut function, plan, entry, true);
    // records = entry[{1}] must be a LIST of row maps
    find_or_raise(&mut function, plan, find_index, entry, true, 1, records);
    require_tag(&mut function, plan, records, true, TAG_LIST);
    ld(&mut function, records, count, 4);
    load_low(&mut function, records, records_base);
    // first pass: extract every row's document BIN pointer/length before the
    // second decode clobbers the decoder cell window
    lg(&mut function, count);
    ic(&mut function, 3);
    function.instruction(&Instruction::I32Shl);
    ic(&mut function, 8);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(row_bins));
    ic(&mut function, 0);
    function.instruction(&Instruction::LocalSet(i));
    loop_open(&mut function, i, count);
    lg(&mut function, records_base);
    lg(&mut function, i);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(row_cell));
    // each row is a one-pair map `{22: dval_map}`
    require_map(&mut function, plan, row_cell, true);
    lg(&mut function, row_cell);
    function.instruction(&Instruction::I32Load(mem32(4)));
    ic(&mut function, 1);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    load_low(&mut function, row_cell, row_pairs);
    require_tag(&mut function, plan, row_pairs, true, TAG_I64);
    lg(&mut function, row_pairs);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalTee(key64));
    function.instruction(&Instruction::I64Const(FULL_RECORD_PAYLOAD));
    function.instruction(&Instruction::I64Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    lg(&mut function, row_pairs);
    ic(&mut function, 16);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(tmp));
    require_map(&mut function, plan, tmp, true);
    find_or_raise(&mut function, plan, find_index, tmp, true, 0, bin_cell);
    require_tag(&mut function, plan, bin_cell, true, TAG_BYTES);
    load_low(&mut function, bin_cell, bin_ptr);
    ld(&mut function, bin_cell, bin_len, 4);
    lg(&mut function, row_bins);
    lg(&mut function, i);
    ic(&mut function, 3);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(tmp));
    lg(&mut function, tmp);
    lg(&mut function, bin_ptr);
    function.instruction(&Instruction::I32Store(mem32(0)));
    lg(&mut function, tmp);
    lg(&mut function, bin_len);
    function.instruction(&Instruction::I32Store(mem32(4)));
    loop_step(&mut function, i);
    // second pass: decode each BIN as a document, clone it out of the
    // decoder cell window and convert it to a named record map
    lg(&mut function, count);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    ic(&mut function, 16);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(out_rows));
    ic(&mut function, 0);
    function.instruction(&Instruction::LocalSet(i));
    loop_open(&mut function, i, count);
    lg(&mut function, row_bins);
    lg(&mut function, i);
    ic(&mut function, 3);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(row_cell));
    // document key mode, then decode the BIN into the scratch cell
    ic(&mut function, ctx as i32);
    lg(&mut function, row_cell);
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_PTR_OFFSET)));
    ic(&mut function, ctx as i32);
    lg(&mut function, row_cell);
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_LEN_OFFSET)));
    store_const(
        &mut function,
        ctx,
        CONTEXT_KEY_MODE_OFFSET,
        KEY_MODE_DOCUMENT,
    );
    ic(&mut function, ctx as i32);
    function.instruction(&Instruction::Call(plan.decode_index));
    require_map(&mut function, plan, bases.scratch, false);
    ic(&mut function, bases.scratch as i32);
    function.instruction(&Instruction::Call(clone_doc));
    function.instruction(&Instruction::LocalSet(cloned));
    lg(&mut function, cloned);
    function.instruction(&Instruction::Call(convert_doc));
    function.instruction(&Instruction::LocalSet(named));
    lg(&mut function, out_rows);
    lg(&mut function, i);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    lg(&mut function, named);
    ic(&mut function, 16);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    loop_step(&mut function, i);
    // fresh LIST cell over the converted rows
    ic(&mut function, 16);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(records));
    st(&mut function, records, 0, TAG_LIST);
    lg(&mut function, records);
    lg(&mut function, count);
    function.instruction(&Instruction::I32Store(mem32(4)));
    lg(&mut function, records);
    lg(&mut function, out_rows);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    lg(&mut function, records);
    function.instruction(&Instruction::End);
    Ok(function)
}

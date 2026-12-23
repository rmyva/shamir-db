//! Document/filter-value conversion helpers plus the batch alias lookup
//! utilities (`alias_find`, `dynmap_find_int`, `query_slot`, `batch_id`);
//! dictionary state helpers live in `dict.rs`.

use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::emit::core::abi::WrapperBases;
use crate::back::emit::core::module::{EmissionPlan, EmitError};
use crate::back::emit::support::db::implementation::{emit_context_init, DB_BUFFER_BYTES};
use crate::back::ir::cell_tag;
use crate::back::runtime::{
    CONTEXT_KEEP_ORDER_OFFSET, CONTEXT_KEY_MODE_OFFSET, CONTEXT_OUTPUT_LEN_OFFSET,
    CONTEXT_OUTPUT_PTR_OFFSET, KEY_MODE_PROTOCOL,
};

/// Cell tags read/emitted here (mirror `runtime::CellTag`; 10 = pre-encoded).
const TAG_BOOL: i32 = 2;
const TAG_I64: i32 = 4;
const TAG_F64: i32 = 5;
const TAG_STRING: i32 = 6;
const TAG_BYTES: i32 = 7;
const TAG_LIST: i32 = 8;
const TAG_RECORD: i32 = cell_tag::RECORD as i32;
const TAG_DYNMAP: i32 = 14;
const TAG_PREENCODED: i32 = 10;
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

fn raise_dict(function: &mut Function, plan: &EmissionPlan) {
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Const(plan.msg_dict_error as i32));
    function.instruction(&Instruction::I32Const(23));
    function.instruction(&Instruction::Call(plan.raise_index));
    function.instruction(&Instruction::Unreachable);
}

/// Copies the 16-byte cell at `src_local` into `dst_local`'s address.
fn copy16_local(function: &mut Function, dst_local: u32, src_local: u32) {
    function.instruction(&Instruction::LocalGet(dst_local));
    function.instruction(&Instruction::LocalGet(src_local));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
}

/// Copies the 16-byte cell at `src_local` into the absolute `dst_addr`.
fn copy16_addr(function: &mut Function, dst_addr: u32, src_local: u32) {
    function.instruction(&Instruction::I32Const(dst_addr as i32));
    function.instruction(&Instruction::LocalGet(src_local));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
}

/// Copies the cell at `src_local` into `dst_base + (index << shift) + extra`.
fn copy16_indexed(
    function: &mut Function,
    dst_base_local: u32,
    index_local: u32,
    shift: i32,
    extra: u32,
    src_local: u32,
) {
    function.instruction(&Instruction::LocalGet(dst_base_local));
    function.instruction(&Instruction::LocalGet(index_local));
    function.instruction(&Instruction::I32Const(shift));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    if extra != 0 {
        function.instruction(&Instruction::I32Const(extra as i32));
        function.instruction(&Instruction::I32Add);
    }
    function.instruction(&Instruction::LocalGet(src_local));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
}

/// Opens a counting loop over `i_local` in `0..count_local` (close with
/// `emit_loop_step`).
fn emit_loop_open(function: &mut Function, i_local: u32, count_local: u32) {
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(i_local));
    function.instruction(&Instruction::LocalGet(count_local));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
}

/// Advances and closes the loop opened by `emit_loop_open`.
fn emit_loop_step(function: &mut Function, i_local: u32) {
    function.instruction(&Instruction::LocalGet(i_local));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(i_local));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
}

/// Recurses element-wise over the LIST cell in the caller's param 0
/// (loop index is local 4).
fn emit_list_map(
    function: &mut Function,
    plan: &EmissionPlan,
    recurse_index: u32,
    count_local: u32,
    base_local: u32,
    region_local: u32,
    out_local: u32,
) {
    let cell_local: u32 = 0;
    let i_local: u32 = 4;
    function.instruction(&Instruction::LocalGet(cell_local));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(count_local));
    function.instruction(&Instruction::LocalGet(cell_local));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(base_local));
    function.instruction(&Instruction::LocalGet(count_local));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(region_local));
    emit_loop_open(function, i_local, count_local);
    function.instruction(&Instruction::LocalGet(base_local));
    function.instruction(&Instruction::LocalGet(i_local));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(recurse_index));
    function.instruction(&Instruction::LocalSet(out_local));
    copy16_indexed(function, region_local, i_local, 4, 0, out_local);
    emit_loop_step(function, i_local);
}

/// Allocates a fresh cell with `tag`, aux = `count_local`, payload =
/// `region_local`, stored into `out_local`.
fn emit_cell_of(
    function: &mut Function,
    plan: &EmissionPlan,
    tag: i32,
    count_local: u32,
    region_local: u32,
    out_local: u32,
) {
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(out_local));
    function.instruction(&Instruction::LocalGet(out_local));
    function.instruction(&Instruction::I32Const(tag));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(out_local));
    function.instruction(&Instruction::LocalGet(count_local));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(out_local));
    function.instruction(&Instruction::LocalGet(region_local));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
}

/// Copies scalar leaf tags (1,2,4,5,6,7) into a fresh heap cell.
fn emit_scalar_copy(function: &mut Function, plan: &EmissionPlan, tag_local: u32, out_local: u32) {
    function.instruction(&Instruction::LocalGet(tag_local));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::LocalGet(tag_local));
    function.instruction(&Instruction::I32Const(7));
    function.instruction(&Instruction::I32LeU);
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::LocalGet(tag_local));
    function.instruction(&Instruction::I32Const(3));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(out_local));
    copy16_local(function, out_local, 0);
    function.instruction(&Instruction::LocalGet(out_local));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
}

/// `(list cell, alias cell) -> 0-based alias index or -1`; -1 on a miss.
pub(crate) fn emit_alias_find_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let (count, base, alen, aptr, i, item) = (2, 3, 4, 5, 6, 7);
    let mut function = Function::new([(6, ValType::I32)]);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_LIST));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(-1));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(count));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(base));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(alen));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(aptr));
    emit_loop_open(&mut function, i, count);
    function.instruction(&Instruction::LocalGet(base));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(item));
    function.instruction(&Instruction::LocalGet(item));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_STRING));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::LocalGet(item));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalGet(alen));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(aptr));
    function.instruction(&Instruction::LocalGet(alen));
    function.instruction(&Instruction::LocalGet(item));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalGet(alen));
    function.instruction(&Instruction::Call(plan.compare_index));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    emit_loop_step(&mut function, i);
    function.instruction(&Instruction::I32Const(-1));
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(map cell, key i32) -> inline value cell address or 0`; never raises.
pub(crate) fn emit_dynmap_find_int_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let _ = plan;
    let (count, pairs, i, pair) = (2, 3, 4, 5);
    let mut function = Function::new([(4, ValType::I32)]);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(count));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(pairs));
    emit_loop_open(&mut function, i, count);
    function.instruction(&Instruction::LocalGet(pairs));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(5));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(pair));
    function.instruction(&Instruction::LocalGet(pair));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_I64));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::LocalGet(pair));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I64ExtendI32S);
    function.instruction(&Instruction::I64Eq);
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(pair));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    emit_loop_step(&mut function, i);
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::End);
    Ok(function)
}

/// Raises error kind 2 with the builder alias message (`alias`, length 5).
fn raise_alias(function: &mut Function, plan: &EmissionPlan) {
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Const(plan.msg_alias as i32));
    function.instruction(&Instruction::I32Const(5));
    function.instruction(&Instruction::Call(plan.raise_index));
    function.instruction(&Instruction::Unreachable);
}

/// `(batch cell, alias cell) -> operation slot i64` over the Batch cell's
/// alias registry at region+16; a bad tag or a miss raises kind 2.
pub(crate) fn emit_query_slot_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let region = 2;
    let mut function = Function::new([(1, ValType::I32)]);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(11));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_alias(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(region));
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::Call(
        plan.alias_find_index
            .ok_or(EmitError::Internal("missing alias_find helper"))?,
    ));
    function.instruction(&Instruction::LocalSet(region));
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32LtS);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_alias(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::I64ExtendI32S);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(batch cell, request id string cell) -> new batch cell`: parses the
/// string's trailing ASCII digits (none reads as 0) and rebuilds the Batch
/// with pair 0's value cell patched to that id.
pub(crate) fn emit_batch_id_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let (len, ptr, pos, old_region, old_pairs, new_pairs, new_plan, new_region, new_batch, ch) =
        (2, 3, 4, 5, 6, 7, 8, 9, 10, 11);
    let acc = 12; // the single i64 local
    let mut function = Function::new([(10, ValType::I32), (1, ValType::I64)]);
    function.instruction(&Instruction::I64Const(0));
    function.instruction(&Instruction::LocalSet(acc));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(len));
    function.instruction(&Instruction::LocalGet(1));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(ptr));
    function.instruction(&Instruction::LocalGet(len));
    function.instruction(&Instruction::LocalSet(pos));
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(ptr));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Sub);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Load8U(mem8(0)));
    function.instruction(&Instruction::LocalTee(ch));
    function.instruction(&Instruction::I32Const(48));
    function.instruction(&Instruction::I32LtU);
    function.instruction(&Instruction::LocalGet(ch));
    function.instruction(&Instruction::I32Const(57));
    function.instruction(&Instruction::I32GtU);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::BrIf(1));
    function.instruction(&Instruction::LocalGet(acc));
    function.instruction(&Instruction::I64Const(10));
    function.instruction(&Instruction::I64Mul);
    function.instruction(&Instruction::LocalGet(ch));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Const(48));
    function.instruction(&Instruction::I64Sub);
    function.instruction(&Instruction::I64Add);
    function.instruction(&Instruction::LocalSet(acc));
    function.instruction(&Instruction::LocalGet(pos));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Sub);
    function.instruction(&Instruction::LocalSet(pos));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(11));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_alias(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(old_region));
    function.instruction(&Instruction::LocalGet(old_region));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(old_pairs));
    function.instruction(&Instruction::I32Const(5 * 2 * CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(new_pairs));
    function.instruction(&Instruction::LocalGet(new_pairs));
    function.instruction(&Instruction::LocalGet(old_pairs));
    function.instruction(&Instruction::I32Const(5 * 2 * CELL));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    function.instruction(&Instruction::LocalGet(new_pairs));
    function.instruction(&Instruction::I32Const(TAG_I64));
    function.instruction(&Instruction::I32Store(mem32(CELL as u32)));
    function.instruction(&Instruction::LocalGet(new_pairs));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Store(mem32((CELL + 4) as u32)));
    function.instruction(&Instruction::LocalGet(new_pairs));
    function.instruction(&Instruction::LocalGet(acc));
    function.instruction(&Instruction::I64Store(mem64((CELL + 8) as u32)));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(new_plan));
    function.instruction(&Instruction::LocalGet(new_plan));
    function.instruction(&Instruction::LocalGet(old_region));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(new_plan));
    function.instruction(&Instruction::LocalGet(old_region));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(new_plan));
    function.instruction(&Instruction::LocalGet(new_pairs));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::I32Const(2 * CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(new_region));
    function.instruction(&Instruction::LocalGet(new_region));
    function.instruction(&Instruction::LocalGet(new_plan));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    function.instruction(&Instruction::LocalGet(new_region));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalGet(old_region));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(new_batch));
    function.instruction(&Instruction::LocalGet(new_batch));
    function.instruction(&Instruction::I32Const(11));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(new_batch));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(new_batch));
    function.instruction(&Instruction::LocalGet(new_region));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(new_batch));
    function.instruction(&Instruction::End);
    Ok(function)
}

/// Encodes the 16-byte cell in `cell_local` through the protocol-mode
/// encoder and wraps the bytes as a fresh `out_tag` heap cell.
fn emit_encode_cell(
    function: &mut Function,
    plan: &EmissionPlan,
    bases: &WrapperBases,
    cell_local: u32,
    buffer_local: u32,
    out_local: u32,
    out_tag: i32,
) {
    let ctx = bases.context;
    emit_context_init(function, bases, DB_BUFFER_BYTES);
    function.instruction(&Instruction::I32Const(DB_BUFFER_BYTES as i32));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(buffer_local));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(buffer_local));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_OUTPUT_PTR_OFFSET)));
    store_i32(function, ctx, CONTEXT_OUTPUT_LEN_OFFSET, 0);
    store_i32(function, ctx, CONTEXT_KEY_MODE_OFFSET, KEY_MODE_PROTOCOL);
    store_i32(function, ctx, CONTEXT_KEEP_ORDER_OFFSET, 1);
    copy16_addr(function, bases.scratch, cell_local);
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::Call(plan.encode_index));
    // later wrapper encodes expect canonical record-map sorting again
    store_i32(function, ctx, CONTEXT_KEEP_ORDER_OFFSET, 0);
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(out_local));
    function.instruction(&Instruction::LocalGet(out_local));
    function.instruction(&Instruction::I32Const(out_tag));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(out_local));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Load(mem32(CONTEXT_OUTPUT_LEN_OFFSET)));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(out_local));
    function.instruction(&Instruction::LocalGet(buffer_local));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(out_local));
    function.instruction(&Instruction::Return);
}

fn store_i32(function: &mut Function, ctx: u32, offset: u32, value: i32) {
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Const(value));
    function.instruction(&Instruction::I32Store(mem32(offset)));
}

/// Wraps a fresh copy of the payload cell as `{key: payload}` and returns it.
fn emit_filter_wrap(function: &mut Function, plan: &EmissionPlan, key: i32, payload_local: u32) {
    let (payload, pairs, keycell, wrap) = (6, 7, 8, 9);
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(payload));
    copy16_local(function, payload, payload_local);
    function.instruction(&Instruction::I32Const(2 * CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(pairs));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(keycell));
    function.instruction(&Instruction::LocalGet(keycell));
    function.instruction(&Instruction::I32Const(TAG_I64));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(keycell));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(keycell));
    function.instruction(&Instruction::I32Const(key));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    copy16_local(function, pairs, keycell);
    function.instruction(&Instruction::LocalGet(pairs));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalGet(payload));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(wrap));
    function.instruction(&Instruction::LocalGet(wrap));
    function.instruction(&Instruction::I32Const(TAG_DYNMAP));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(wrap));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(wrap));
    function.instruction(&Instruction::LocalGet(pairs));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(wrap));
    function.instruction(&Instruction::Return);
}

/// `(value cell) -> DVal-shaped cell tree` with canonical `K(F)` BYTES keys
/// and tag-10 pre-encoded executable FilterValue marker maps.
pub(crate) fn emit_normalize_doc_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let normalize = plan
        .normalize_doc_index
        .ok_or(EmitError::Internal("missing normalize_doc helper"))?;
    let resolve = plan
        .dict_resolve_index
        .ok_or(EmitError::Internal("missing dict resolve helper"))?;
    let (tag, count, region, i, out, desc, name_len, name_ptr) = (1, 2, 3, 4, 5, 6, 7, 8);
    let (w, blob, keycell, buffer) = (9, 10, 11, 12);
    let id = 14; // the single i64 local
    let mut function = Function::new([(13, ValType::I32), (1, ValType::I64)]);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(tag));
    emit_scalar_copy(&mut function, plan, tag, out);
    function.instruction(&Instruction::LocalGet(tag));
    function.instruction(&Instruction::I32Const(TAG_LIST));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    emit_list_map(&mut function, plan, normalize, count, region, out, name_ptr);
    emit_cell_of(&mut function, plan, TAG_LIST, count, out, name_len);
    function.instruction(&Instruction::LocalGet(name_len));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(tag));
    function.instruction(&Instruction::I32Const(TAG_RECORD));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(count));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(region));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64Const(32));
    function.instruction(&Instruction::I64ShrU);
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(desc));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32Const(5));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(out));
    emit_loop_open(&mut function, i, count);
    function.instruction(&Instruction::LocalGet(desc));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(3));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(name_len));
    function.instruction(&Instruction::LocalGet(desc));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(3));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Const(8));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(name_ptr));
    function.instruction(&Instruction::LocalGet(name_ptr));
    function.instruction(&Instruction::LocalGet(name_len));
    function.instruction(&Instruction::Call(resolve));
    function.instruction(&Instruction::LocalSet(id));
    function.instruction(&Instruction::LocalGet(id));
    function.instruction(&Instruction::I64Const(0xff));
    function.instruction(&Instruction::I64LeU);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::LocalGet(id));
    function.instruction(&Instruction::I64Const(0xffff));
    function.instruction(&Instruction::I64LeU);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::LocalGet(id));
    function.instruction(&Instruction::I64Const(0xffff_ffff));
    function.instruction(&Instruction::I64LeU);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::I32Const(8));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalSet(w));
    function.instruction(&Instruction::I32Const(8));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(blob));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::LocalGet(id));
    function.instruction(&Instruction::I64Store(mem64(0)));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(keycell));
    function.instruction(&Instruction::LocalGet(keycell));
    function.instruction(&Instruction::I32Const(TAG_BYTES));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(keycell));
    function.instruction(&Instruction::LocalGet(w));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(keycell));
    function.instruction(&Instruction::LocalGet(blob));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    copy16_indexed(&mut function, out, i, 5, 0, keycell);
    function.instruction(&Instruction::LocalGet(region));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(normalize));
    function.instruction(&Instruction::LocalSet(name_ptr));
    copy16_indexed(&mut function, out, i, 5, 16, name_ptr);
    emit_loop_step(&mut function, i);
    emit_cell_of(&mut function, plan, TAG_DYNMAP, count, out, name_len);
    function.instruction(&Instruction::LocalGet(name_len));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(tag));
    function.instruction(&Instruction::I32Const(TAG_DYNMAP));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    emit_encode_cell(&mut function, plan, &bases, 0, buffer, out, TAG_PREENCODED);
    function.instruction(&Instruction::End);
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(value cell) -> BIN cell`: normalizes the document, then encodes it into
/// one DVal MessagePack payload (insertion-order maps).
pub(crate) fn emit_encode_doc_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let normalize = plan
        .normalize_doc_index
        .ok_or(EmitError::Internal("missing normalize_doc helper"))?;
    let (norm, buffer, out) = (1, 2, 3);
    let mut function = Function::new([(3, ValType::I32)]);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::Call(normalize));
    function.instruction(&Instruction::LocalSet(norm));
    emit_encode_cell(&mut function, plan, &bases, norm, buffer, out, TAG_BYTES);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(value cell) -> FilterValue cell` (scalars wrapped, markers passed).
pub(crate) fn emit_filter_value_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let (tag, count, region, listcell, out) = (1, 2, 3, 10, 11);
    let mut function = Function::new([(11, ValType::I32)]);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(tag));
    function.instruction(&Instruction::LocalGet(tag));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(out));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::I32Const(TAG_I64));
    function.instruction(&Instruction::I32Store(mem32(0)));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Store(mem32(4)));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::I64Const(0));
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    for (tag_value, key) in [
        (TAG_BOOL, 1),
        (TAG_I64, 2),
        (TAG_F64, 3),
        (TAG_BYTES, 4),
        (TAG_STRING, 5),
    ] {
        function.instruction(&Instruction::LocalGet(tag));
        function.instruction(&Instruction::I32Const(tag_value));
        function.instruction(&Instruction::I32Eq);
        function.instruction(&Instruction::If(BlockType::Empty));
        emit_filter_wrap(&mut function, plan, key, 0);
        function.instruction(&Instruction::End);
    }
    function.instruction(&Instruction::LocalGet(tag));
    function.instruction(&Instruction::I32Const(TAG_LIST));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    emit_list_map(
        &mut function,
        plan,
        plan.filter_value_index
            .ok_or(EmitError::Internal("missing filter_value helper"))?,
        count,
        region,
        out,
        listcell,
    );
    emit_cell_of(&mut function, plan, TAG_LIST, count, out, listcell);
    emit_filter_wrap(&mut function, plan, 6, listcell);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(tag));
    function.instruction(&Instruction::I32Const(TAG_DYNMAP));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(document cell) -> language cell tree` via the guest dictionary.
pub(crate) fn emit_convert_doc_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let (tag, count, pairs_old, i, region, out, pairs, key, namecell) = (1, 2, 3, 4, 5, 6, 7, 8, 9);
    let width_ptr = 10;
    let id = 11; // the single i64 local
    let mut function = Function::new([(10, ValType::I32), (1, ValType::I64)]);
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::LocalSet(tag));
    emit_scalar_copy(&mut function, plan, tag, out);
    function.instruction(&Instruction::LocalGet(tag));
    function.instruction(&Instruction::I32Const(TAG_LIST));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    emit_list_map(
        &mut function,
        plan,
        plan.convert_doc_index
            .ok_or(EmitError::Internal("missing convert_doc helper"))?,
        count,
        pairs_old,
        region,
        out,
    );
    emit_cell_of(&mut function, plan, TAG_LIST, count, region, out);
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(tag));
    function.instruction(&Instruction::I32Const(TAG_DYNMAP));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(count));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(pairs_old));
    function.instruction(&Instruction::LocalGet(count));
    function.instruction(&Instruction::I32Const(5));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(pairs));
    emit_loop_open(&mut function, i, count);
    function.instruction(&Instruction::LocalGet(pairs_old));
    function.instruction(&Instruction::LocalGet(i));
    function.instruction(&Instruction::I32Const(5));
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(key));
    function.instruction(&Instruction::LocalGet(key));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I32Const(TAG_BYTES));
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(key));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalTee(width_ptr));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::LocalGet(width_ptr));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::LocalGet(width_ptr));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::LocalGet(width_ptr));
    function.instruction(&Instruction::I32Const(8));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalGet(key));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(width_ptr));
    function.instruction(&Instruction::LocalGet(key));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Const(1));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
    function.instruction(&Instruction::LocalGet(width_ptr));
    function.instruction(&Instruction::I32Load8U(mem8(0)));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::LocalGet(key));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Const(2));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
    function.instruction(&Instruction::LocalGet(width_ptr));
    function.instruction(&Instruction::I32Load16U(mem8(0)));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::LocalGet(key));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::I32Const(4));
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
    function.instruction(&Instruction::LocalGet(width_ptr));
    function.instruction(&Instruction::I32Load(mem32(0)));
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::Else);
    function.instruction(&Instruction::LocalGet(width_ptr));
    function.instruction(&Instruction::I64Load(mem64(0)));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::LocalSet(id));
    function.instruction(&Instruction::LocalGet(id));
    function.instruction(&Instruction::Call(
        plan.dict_name_index
            .ok_or(EmitError::Internal("missing dict_name helper"))?,
    ));
    function.instruction(&Instruction::LocalSet(namecell));
    copy16_indexed(&mut function, pairs, i, 5, 0, namecell);
    function.instruction(&Instruction::LocalGet(key));
    function.instruction(&Instruction::I32Const(CELL));
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::Call(
        plan.convert_doc_index
            .ok_or(EmitError::Internal("missing convert_doc helper"))?,
    ));
    function.instruction(&Instruction::LocalSet(out));
    copy16_indexed(&mut function, pairs, i, 5, 16, out);
    emit_loop_step(&mut function, i);
    emit_cell_of(&mut function, plan, TAG_DYNMAP, count, pairs, out);
    function.instruction(&Instruction::LocalGet(out));
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    raise_dict(&mut function, plan);
    function.instruction(&Instruction::End);
    Ok(function)
}

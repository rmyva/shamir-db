//! Stage-2 direct database call helpers: one generated Wasm function per
//! host operation (`db_get`, `db_insert`, `db_query`).
//!
//! Signature `(table cell: i32, argument cell: i32) -> i32`; the result is a
//! fresh cell holding the DECODED root value of the host's answer (the typed
//! projection runs afterwards in the call site's projection helper). Steps:
//!
//! 1. read the table name pointer/length from the string cell;
//! 2. unless the argument is the null cell of a `db_query` (zero filter
//!    length means no filter), encode the argument cell into a lazily
//!    allocated per-execution buffer (context slot) through the shared encoder;
//! 3. call the host import; a zero answer is the null cell;
//! 4. decode the packed answer with the shared decoder into the context
//!    scratch cell and copy it into a fresh heap cell (the decoder's cell
//!    slots are reused by the next call).
//!
//! Both the encoder and the decoder keep their state in the runtime context,
//! so every phase re-initialises it exactly like the call wrapper does.

use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::emit::core::abi::WrapperBases;
use crate::back::emit::core::module::{EmissionPlan, EmitError};
use crate::back::ir::DbOp;
use crate::back::runtime::{
    CONTEXT_CELL_BASE_OFFSET, CONTEXT_FRAME_BASE_OFFSET, CONTEXT_INPUT_LEN_OFFSET,
    CONTEXT_INPUT_PTR_OFFSET, CONTEXT_KEEP_ORDER_OFFSET, CONTEXT_KEY_MODE_OFFSET,
    CONTEXT_OUTPUT_CAP_OFFSET, CONTEXT_OUTPUT_LEN_OFFSET, CONTEXT_OUTPUT_PTR_OFFSET,
    CONTEXT_RESERVED_OFFSET, CONTEXT_SCRATCH_OFFSET, KEY_MODE_PROTOCOL, KEY_MODE_RECORD,
};

/// Capacity of the per-execution argument buffer: the encoder raises its
/// output-cap error (kind 3) when a document or filter does not fit.
pub(crate) const DB_BUFFER_BYTES: u32 = 1_024 * 1_024;
pub(crate) const CONTEXT_DB_BUFFER_OFFSET: u32 = 56;

/// Stable cell tag of the null cell (mirrors `runtime::CellTag::Null`).
const TAG_NULL: i32 = 1;

/// Host import name of one operation (module `shamir_host`).
pub(crate) fn host_import_name(op: DbOp) -> &'static str {
    match op {
        DbOp::Get => "db_get",
        DbOp::Insert => "db_insert",
        DbOp::Query => "db_query",
    }
}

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

/// Single-instruction push helpers keep the numeric-wire emitters terse.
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
fn ld_into(function: &mut Function, src: u32, dst: u32, offset: u32) {
    lg(function, src);
    function.instruction(&Instruction::I32Load(mem32(offset)));
    function.instruction(&Instruction::LocalSet(dst));
}
/// Loads the payload's low 32 bits of `src` into `dst`.
fn load_low(function: &mut Function, src: u32, dst: u32) {
    lg(function, src);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(dst));
}
/// Pushes `src.tag != tag` for the caller's `If`.
fn tag_ne(function: &mut Function, src: u32, is_local: bool, tag: i32) {
    if is_local {
        lg(function, src);
    } else {
        ic(function, src as i32);
    }
    function.instruction(&Instruction::I32Load(mem32(0)));
    ic(function, tag);
    function.instruction(&Instruction::I32Ne);
}
fn raise_at(function: &mut Function, plan: &EmissionPlan, kind: i32, message: u32, len: u32) {
    ic(function, kind);
    ic(function, message as i32);
    ic(function, len as i32);
    function.instruction(&Instruction::Call(plan.raise_index));
    function.instruction(&Instruction::Unreachable);
}
fn raise_if_tag_ne(
    function: &mut Function,
    plan: &EmissionPlan,
    src: u32,
    is_local: bool,
    tag: i32,
    kind: i32,
) {
    let (message, message_len) = if kind == 2 {
        (plan.msg_alias, MSG_LEN)
    } else {
        (plan.msg_arg, 3)
    };
    tag_ne(function, src, is_local, tag);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_at(function, plan, kind, message, message_len);
    function.instruction(&Instruction::End);
}
fn end_if(function: &mut Function) {
    function.instruction(&Instruction::End);
}
/// Opens `for i in 0..count` over the i32 locals (caller closes with
/// `loop_step`).
fn loop_open(function: &mut Function, i_local: u32, count_local: u32) {
    function.instruction(&Instruction::Block(BlockType::Empty));
    function.instruction(&Instruction::Loop(BlockType::Empty));
    lg(function, i_local);
    lg(function, count_local);
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::BrIf(1));
}
/// Increments the loop index and closes the loop's `Loop`/`Block`.
fn loop_step(function: &mut Function, i_local: u32) {
    lg(function, i_local);
    ic(function, 1);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(i_local));
    function.instruction(&Instruction::Br(0));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
}
/// Stores `src_local` (zero-extended) as a cell payload pointer.
fn store_ptr(function: &mut Function, cell_local: u32, src_local: u32) {
    lg(function, cell_local);
    lg(function, src_local);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
}
fn require_dynamic_map(function: &mut Function, plan: &EmissionPlan, cell: u32, is_local: bool) {
    raise_if_tag_ne(function, plan, cell, is_local, TAG_DYNAMIC_MAP, 3);
}
fn memory_copy_from(function: &mut Function, dst_local: u32, src_local: u32, size: i32) {
    lg(function, dst_local);
    lg(function, src_local);
    ic(function, size);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
}

fn store_i32(function: &mut Function, ctx: u32, offset: u32, value: u32) {
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Const(value as i32));
    function.instruction(&Instruction::I32Store(mem32(offset)));
}

/// Re-initialises the runtime context like the call wrapper's prologue: the
/// header is zeroed, then the frame/cell/scratch bases and the output cap
/// are stored. Shared by the helpers and the wrapper's pre-encode reset.
pub(crate) fn emit_context_init(function: &mut Function, bases: &WrapperBases, output_cap: u32) {
    function.instruction(&Instruction::I32Const(bases.context as i32));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::I32Const(CONTEXT_RESERVED_OFFSET as i32));
    function.instruction(&Instruction::MemoryFill(0));
    store_i32(
        function,
        bases.context,
        CONTEXT_FRAME_BASE_OFFSET,
        bases.frame,
    );
    store_i32(
        function,
        bases.context,
        CONTEXT_CELL_BASE_OFFSET,
        bases.cell,
    );
    store_i32(
        function,
        bases.context,
        CONTEXT_SCRATCH_OFFSET,
        bases.scratch,
    );
    store_i32(
        function,
        bases.context,
        CONTEXT_OUTPUT_CAP_OFFSET,
        output_cap,
    );
}

/// Copies the 16-byte cell at `from_local` into the 16 bytes at the absolute
/// address `to_addr`.
fn copy_cell_to_address(function: &mut Function, to_addr: u32, from_local: u32) {
    for offset in [0u32, 4] {
        function.instruction(&Instruction::I32Const(to_addr as i32));
        function.instruction(&Instruction::LocalGet(from_local));
        function.instruction(&Instruction::I32Load(mem32(offset)));
        function.instruction(&Instruction::I32Store(mem32(offset)));
    }
    function.instruction(&Instruction::I32Const(to_addr as i32));
    function.instruction(&Instruction::LocalGet(from_local));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64Store(mem64(8)));
}

/// Emits the helper of one operation. `import_index` is the host import's
/// function index.
pub(crate) fn emit_db_call_helper(
    plan: &EmissionPlan,
    op: DbOp,
    import_index: u32,
) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    // params: 0 table cell, 1 argument cell; locals follow.
    let table_ptr: u32 = 2;
    let table_len: u32 = 3;
    let arg_ptr: u32 = 4;
    let arg_len: u32 = 5;
    let buffer: u32 = 6;
    let cell: u32 = 7;
    let packed: u32 = 8;
    let mut function = Function::new([(6, ValType::I32), (1, ValType::I64)]);

    // table name pointer (payload low) and length (aux)
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(table_ptr));
    function.instruction(&Instruction::LocalGet(0));
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(table_len));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(arg_ptr));
    function.instruction(&Instruction::I32Const(0));
    function.instruction(&Instruction::LocalSet(arg_len));

    // encode the argument (a null query filter sends zero bytes)
    let conditional = op == DbOp::Query;
    if conditional {
        function.instruction(&Instruction::LocalGet(1));
        function.instruction(&Instruction::I32Load(mem32(0)));
        function.instruction(&Instruction::I32Const(TAG_NULL));
        function.instruction(&Instruction::I32Ne);
        function.instruction(&Instruction::If(BlockType::Empty));
    }
    emit_context_init(&mut function, &bases, DB_BUFFER_BYTES);
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Load(mem32(CONTEXT_DB_BUFFER_OFFSET)));
    function.instruction(&Instruction::LocalTee(buffer));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    function.instruction(&Instruction::I32Const(DB_BUFFER_BYTES as i32));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(buffer));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(buffer));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_DB_BUFFER_OFFSET)));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(buffer));
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_OUTPUT_PTR_OFFSET)));
    store_i32(&mut function, ctx, CONTEXT_OUTPUT_LEN_OFFSET, 0);
    copy_cell_to_address(&mut function, bases.scratch, 1);
    // record key mode: the host answer maps named QueryValue fields
    store_i32(
        &mut function,
        ctx,
        CONTEXT_KEY_MODE_OFFSET,
        KEY_MODE_RECORD as u32,
    );
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::Call(plan.encode_index));
    function.instruction(&Instruction::LocalGet(buffer));
    function.instruction(&Instruction::LocalSet(arg_ptr));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::I32Load(mem32(CONTEXT_OUTPUT_LEN_OFFSET)));
    function.instruction(&Instruction::LocalSet(arg_len));
    if conditional {
        function.instruction(&Instruction::End);
    }

    // host call; zero is "absent" and reads as the null cell
    function.instruction(&Instruction::LocalGet(table_ptr));
    function.instruction(&Instruction::LocalGet(table_len));
    function.instruction(&Instruction::LocalGet(arg_ptr));
    function.instruction(&Instruction::LocalGet(arg_len));
    function.instruction(&Instruction::Call(import_index));
    function.instruction(&Instruction::LocalTee(packed));
    function.instruction(&Instruction::I64Eqz);
    function.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    function.instruction(&Instruction::I32Const(bases.null as i32));
    function.instruction(&Instruction::Else);
    // decode the packed answer into the context scratch cell
    emit_context_init(&mut function, &bases, bases.output_cap);
    store_i32(
        &mut function,
        ctx,
        CONTEXT_KEY_MODE_OFFSET,
        KEY_MODE_RECORD as u32,
    );
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(packed));
    function.instruction(&Instruction::I64Const(32));
    function.instruction(&Instruction::I64ShrU);
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_PTR_OFFSET)));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::LocalGet(packed));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_LEN_OFFSET)));
    function.instruction(&Instruction::I32Const(ctx as i32));
    function.instruction(&Instruction::Call(plan.decode_index));
    // fresh cell holding the decoded root (the scratch slot is reused)
    function.instruction(&Instruction::I32Const(16));
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(cell));
    for offset in [0u32, 4] {
        function.instruction(&Instruction::LocalGet(cell));
        function.instruction(&Instruction::I32Const(bases.scratch as i32));
        function.instruction(&Instruction::I32Load(mem32(offset)));
        function.instruction(&Instruction::I32Store(mem32(offset)));
    }
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::I32Const(bases.scratch as i32));
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64Store(mem64(8)));
    function.instruction(&Instruction::LocalGet(cell));
    function.instruction(&Instruction::End);
    function.instruction(&Instruction::End);
    Ok(function)
}

// ---------------------------------------------------------------------------
// Numeric Batch cell/response helpers (`batch_read`/`batch_insert`,
// `db_execute`, `response_rows`/`response_inserted`)
// ---------------------------------------------------------------------------
//
// Cell layouts implemented here:
//
// Batch cell (tag 11): payload low 32 bits = region pointer; the region is
// two contiguous 16-byte cells: cell 0 = plan root DYNAMIC_MAP cell (tag 14,
// aux = 5 pairs, payload = pairs region pointer), cell 1 = alias registry
// LIST cell (tag 8, aux = count, payload = alias-items region of STRING cell
// copies; append order equals slot index). The five plan pairs in order:
// `{0: id}` (I64), `{2: transactional}` (BOOL), `{7: queries}` (DYNAMIC_MAP
// of `{slot: entry}` pairs), `{8: return_all}` (BOOL true), `{10: limits}`.
//
// Response cell (tag 13): aux = raw response byte length; payload =
// `(alias_list_cell_addr << 32) | response_bytes_ptr`. The host `db_execute`
// import returns `(ptr << 32) | len`, so the pointer is bits 32..63 of the
// packed i64.

/// Cap on operations per batch plan (the design `max_queries`).
const MAX_BATCH_OPERATIONS: i32 = 50;
/// Longest alias accepted by `batch_read`/`batch_insert`.
const MAX_ALIAS_BYTES: i32 = 64;
/// Cell tags the helpers read (mirror `runtime::CellTag`).
const TAG_I64: i32 = 4;
const TAG_LIST: i32 = 8;
const TAG_STRING: i32 = 6;
const TAG_DYNAMIC_MAP: i32 = 14;
/// Stable cell tags of the Batch/Response envelopes.
const BATCH_TAG: i32 = 11;
const RESPONSE_TAG: i32 = 13;
/// The alias/bound helpers share a five-byte kind-2 message.
const MSG_LEN: u32 = 5;

/// `(batch cell, alias cell, entry cell) -> new batch cell`: validates the
/// alias (1..=64 ASCII identifier bytes, unique) and the operation cap, then
/// returns a copy of the Batch whose `queries` map and alias registry gained
/// one pair; the input Batch cell is never mutated.
pub(crate) fn emit_batch_append_helper(plan: &EmissionPlan) -> Result<Function, EmitError> {
    let aptr: u32 = 3;
    let alen: u32 = 4;
    let ch: u32 = 5;
    let idx: u32 = 6;
    let region: u32 = 7;
    let old_pairs: u32 = 8;
    let queries: u32 = 9;
    let count: u32 = 10;
    let qpairs: u32 = 11;
    let item: u32 = 12;
    let qpairs_new: u32 = 13;
    let new_pairs: u32 = 14;
    let items_old: u32 = 15;
    let items_new: u32 = 16;
    let alist: u32 = 17;
    let new_region: u32 = 18;
    let new_batch: u32 = 19;
    let mut function = Function::new([(17, ValType::I32)]);

    load_low(&mut function, 1, aptr);
    ld_into(&mut function, 1, alen, 4);
    // length 1..=64
    lg(&mut function, alen);
    function.instruction(&Instruction::I32Eqz);
    lg(&mut function, alen);
    ic(&mut function, MAX_ALIAS_BYTES);
    function.instruction(&Instruction::I32GtU);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_at(&mut function, plan, 2, plan.msg_alias, MSG_LEN);
    end_if(&mut function);
    // every byte: letter, underscore, or (not the first) digit
    ic(&mut function, 0);
    function.instruction(&Instruction::LocalSet(idx));
    loop_open(&mut function, idx, alen);
    lg(&mut function, aptr);
    lg(&mut function, idx);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Load8U(MemArg {
        offset: 0,
        align: 0,
        memory_index: 0,
    }));
    function.instruction(&Instruction::LocalSet(ch));
    // lower: ch - 'a' <=u 25; upper: ch - 'A' <=u 25; underscore
    for base in [97, 65] {
        lg(&mut function, ch);
        ic(&mut function, base);
        function.instruction(&Instruction::I32Sub);
        ic(&mut function, 25);
        function.instruction(&Instruction::I32LeU);
    }
    function.instruction(&Instruction::I32Or);
    lg(&mut function, ch);
    ic(&mut function, 95);
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::I32Or);
    // digit when not the first byte
    lg(&mut function, ch);
    ic(&mut function, 48);
    function.instruction(&Instruction::I32Sub);
    ic(&mut function, 9);
    function.instruction(&Instruction::I32LeU);
    lg(&mut function, idx);
    ic(&mut function, 0);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_at(&mut function, plan, 2, plan.msg_alias, MSG_LEN);
    end_if(&mut function);
    loop_step(&mut function, idx);

    // the input must be a Batch cell whose plan root is the 5-pair template
    raise_if_tag_ne(&mut function, plan, 0, true, BATCH_TAG, 2);
    load_low(&mut function, 0, region);
    require_dynamic_map(&mut function, plan, region, true);
    lg(&mut function, region);
    function.instruction(&Instruction::I32Load(mem32(4)));
    ic(&mut function, 5);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_at(&mut function, plan, 2, plan.msg_alias, MSG_LEN);
    end_if(&mut function);
    load_low(&mut function, region, old_pairs);
    // `queries` is plan pair 2: its value cell lives at old_pairs + 80
    lg(&mut function, old_pairs);
    ic(&mut function, 80);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(queries));
    ld_into(&mut function, queries, count, 4);
    load_low(&mut function, queries, qpairs);
    // operation cap
    lg(&mut function, count);
    ic(&mut function, MAX_BATCH_OPERATIONS);
    function.instruction(&Instruction::I32GeU);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_at(&mut function, plan, 2, plan.msg_bound, MSG_LEN);
    end_if(&mut function);
    // alias registry: LIST cell whose aux matches the query count
    lg(&mut function, region);
    ic(&mut function, 16);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(alist));
    raise_if_tag_ne(&mut function, plan, alist, true, TAG_LIST, 2);
    lg(&mut function, alist);
    function.instruction(&Instruction::I32Load(mem32(4)));
    lg(&mut function, count);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_at(&mut function, plan, 2, plan.msg_alias, MSG_LEN);
    end_if(&mut function);
    load_low(&mut function, alist, items_old);
    // duplicate alias scan over the stored STRING cell copies
    ic(&mut function, 0);
    function.instruction(&Instruction::LocalSet(idx));
    loop_open(&mut function, idx, count);
    lg(&mut function, items_old);
    lg(&mut function, idx);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(item));
    lg(&mut function, item);
    function.instruction(&Instruction::I32Load(mem32(0)));
    ic(&mut function, TAG_STRING);
    function.instruction(&Instruction::I32Eq);
    ld_into(&mut function, item, ch, 4);
    lg(&mut function, ch);
    lg(&mut function, alen);
    function.instruction(&Instruction::I32Eq);
    function.instruction(&Instruction::I32And);
    function.instruction(&Instruction::If(BlockType::Empty));
    lg(&mut function, aptr);
    lg(&mut function, alen);
    lg(&mut function, item);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    lg(&mut function, ch);
    function.instruction(&Instruction::Call(plan.compare_index));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_at(&mut function, plan, 2, plan.msg_alias, MSG_LEN);
    end_if(&mut function);
    end_if(&mut function);
    loop_step(&mut function, idx);

    // new queries pairs region: old pairs, then the new (slot, entry) pair
    lg(&mut function, count);
    ic(&mut function, 1);
    function.instruction(&Instruction::I32Add);
    ic(&mut function, 5);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(qpairs_new));
    lg(&mut function, qpairs_new);
    lg(&mut function, qpairs);
    lg(&mut function, count);
    ic(&mut function, 5);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    lg(&mut function, qpairs_new);
    lg(&mut function, count);
    ic(&mut function, 5);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(item));
    // key cell: I64 slot index = count; value cell: copy of the entry cell
    st(&mut function, item, 0, TAG_I64);
    st(&mut function, item, 4, 0);
    lg(&mut function, item);
    lg(&mut function, count);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Store(mem64(8)));
    lg(&mut function, item);
    ic(&mut function, 16);
    function.instruction(&Instruction::I32Add);
    lg(&mut function, 2);
    ic(&mut function, 16);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    // new plan pairs region: 160 bytes copied, the `queries` cell replaced
    ic(&mut function, 5 * 32);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(new_pairs));
    memory_copy_from(&mut function, new_pairs, old_pairs, 5 * 32);
    lg(&mut function, new_pairs);
    ic(&mut function, 80);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(item));
    st(&mut function, item, 0, TAG_DYNAMIC_MAP);
    lg(&mut function, item);
    lg(&mut function, count);
    ic(&mut function, 1);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Store(mem32(4)));
    store_ptr(&mut function, item, qpairs_new);
    // new alias items region: old copies plus a copy of the alias cell
    lg(&mut function, count);
    ic(&mut function, 1);
    function.instruction(&Instruction::I32Add);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(items_new));
    lg(&mut function, items_new);
    lg(&mut function, items_old);
    lg(&mut function, count);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    lg(&mut function, items_new);
    lg(&mut function, count);
    ic(&mut function, 4);
    function.instruction(&Instruction::I32Shl);
    function.instruction(&Instruction::I32Add);
    lg(&mut function, 1);
    ic(&mut function, 16);
    function.instruction(&Instruction::MemoryCopy {
        src_mem: 0,
        dst_mem: 0,
    });
    // new 2-cell region: plan root cell + alias registry cell
    ic(&mut function, 32);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(new_region));
    st(&mut function, new_region, 0, TAG_DYNAMIC_MAP);
    st(&mut function, new_region, 4, 5);
    store_ptr(&mut function, new_region, new_pairs);
    lg(&mut function, new_region);
    ic(&mut function, 16);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(item));
    st(&mut function, item, 0, TAG_LIST);
    lg(&mut function, item);
    lg(&mut function, count);
    ic(&mut function, 1);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I32Store(mem32(4)));
    store_ptr(&mut function, item, items_new);
    // fresh Batch cell over the new region
    ic(&mut function, 16);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(new_batch));
    st(&mut function, new_batch, 0, BATCH_TAG);
    st(&mut function, new_batch, 4, 0);
    store_ptr(&mut function, new_batch, new_region);
    lg(&mut function, new_batch);
    function.instruction(&Instruction::End);
    Ok(function)
}

/// `(batch cell) -> response cell`: encodes the Batch cell, calls the host
/// `db_execute` import and wraps the packed answer `(ptr, len)` together
/// with the request's alias registry into an opaque response cell.
pub(crate) fn emit_db_execute_helper(
    plan: &EmissionPlan,
    import_index: u32,
) -> Result<Function, EmitError> {
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let buffer: u32 = 1;
    let length: u32 = 2;
    let cell: u32 = 3;
    let region: u32 = 4;
    let packed: u32 = 5; // i64
    let mut function = Function::new([(4, ValType::I32), (1, ValType::I64)]);
    raise_if_tag_ne(&mut function, plan, 0, true, BATCH_TAG, 2);
    load_low(&mut function, 0, region);
    require_dynamic_map(&mut function, plan, region, true);
    lg(&mut function, region);
    function.instruction(&Instruction::I32Load(mem32(4)));
    ic(&mut function, 5);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_at(&mut function, plan, 2, plan.msg_alias, MSG_LEN);
    end_if(&mut function);
    emit_context_init(&mut function, &bases, DB_BUFFER_BYTES);
    // lazily allocate the per-execution encoder buffer at offset 56
    ic(&mut function, ctx as i32);
    function.instruction(&Instruction::I32Load(mem32(CONTEXT_DB_BUFFER_OFFSET)));
    function.instruction(&Instruction::LocalTee(buffer));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    ic(&mut function, DB_BUFFER_BYTES as i32);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(buffer));
    ic(&mut function, ctx as i32);
    lg(&mut function, buffer);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_DB_BUFFER_OFFSET)));
    end_if(&mut function);
    ic(&mut function, ctx as i32);
    lg(&mut function, buffer);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_OUTPUT_PTR_OFFSET)));
    store_i32(&mut function, ctx, CONTEXT_OUTPUT_LEN_OFFSET, 0);
    // the plan root is the first cell of the Batch region; the Batch cell itself
    // is not encodable
    copy_cell_to_address(&mut function, bases.scratch, region);
    // the request keeps the insertion order of its dynamic maps (`queries`)
    store_i32(&mut function, ctx, CONTEXT_KEEP_ORDER_OFFSET, 1);
    store_i32(
        &mut function,
        ctx,
        CONTEXT_KEY_MODE_OFFSET,
        KEY_MODE_PROTOCOL as u32,
    );
    ic(&mut function, ctx as i32);
    function.instruction(&Instruction::Call(plan.encode_index));
    store_i32(&mut function, ctx, CONTEXT_KEEP_ORDER_OFFSET, 0);
    ic(&mut function, ctx as i32);
    function.instruction(&Instruction::I32Load(mem32(CONTEXT_OUTPUT_LEN_OFFSET)));
    function.instruction(&Instruction::LocalSet(length));
    lg(&mut function, buffer);
    lg(&mut function, length);
    function.instruction(&Instruction::Call(import_index));
    function.instruction(&Instruction::LocalSet(packed));
    // response cell: tag RESPONSE, aux = length, payload = (alias << 32) | ptr
    ic(&mut function, 16);
    function.instruction(&Instruction::Call(plan.alloc_index));
    function.instruction(&Instruction::LocalSet(cell));
    st(&mut function, cell, 0, RESPONSE_TAG);
    lg(&mut function, cell);
    lg(&mut function, packed);
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I32Store(mem32(4)));
    lg(&mut function, cell);
    lg(&mut function, region);
    ic(&mut function, 16);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Const(32));
    function.instruction(&Instruction::I64Shl);
    lg(&mut function, packed);
    function.instruction(&Instruction::I64Const(32));
    function.instruction(&Instruction::I64ShrU);
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Or);
    function.instruction(&Instruction::I64Store(mem64(8)));
    if let Some(tx_check) = plan.tx_check_plan {
        lg(&mut function, 0);
        lg(&mut function, cell);
        function.instruction(&Instruction::Call(tx_check.helper_index));
        function.instruction(&Instruction::LocalSet(cell));
    }
    lg(&mut function, cell);
    if let Some(skip_check_index) = plan.skip_check_index {
        function.instruction(&Instruction::Call(skip_check_index));
    }
    function.instruction(&Instruction::End);
    Ok(function)
}

//! Numeric-wire transaction-outcome validation for transactional batch
//! responses: the request's plan `{2: transactional}` boolean gates the
//! check, and the reply's `{5: transaction}` object carries the numeric
//! status/abort-code fields.

use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

use crate::back::emit::core::module::{static_address, EmissionPlan, EmitError};
use crate::back::emit::support::db::implementation::emit_context_init;
use crate::back::runtime::{
    CONTEXT_INPUT_LEN_OFFSET, CONTEXT_INPUT_PTR_OFFSET, CONTEXT_KEY_MODE_OFFSET, KEY_MODE_PROTOCOL,
};

const TAG_BOOL: i32 = 2;
const TAG_I64: i32 = 4;
const TAG_DYNAMIC_MAP: i32 = 14;
const BATCH_TAG: i32 = 11;

const REFERENCE_MESSAGE: &[u8] = b"batch reference did not resolve to the expected scalar";
const CONFLICT_MESSAGE: &[u8] = b"transactional batch aborted by a conflict";
const ABORTED_MESSAGE: &[u8] = b"transactional batch aborted";
const UNKNOWN_MESSAGE: &[u8] = b"transactional batch outcome is unknown";

/// Numeric abort codes of the engine (`TxConflict`, `SkipAborted`).
const CODE_TX_CONFLICT: i64 = 15;
const CODE_SKIP_ABORTED: i64 = 26;

/// The four constant messages used by the lazy transactional checker.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TxCheckStrings {
    reference_message: u32,
    conflict_message: u32,
    aborted_message: u32,
    unknown_message: u32,
}

/// The registered `(request, response) -> response` transaction checker.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TxCheckPlan {
    pub(crate) helper_index: u32,
    pub(crate) strings: TxCheckStrings,
}

/// Append transaction-only strings to the static image.
pub(crate) fn append_tx_check_strings(
    image: &mut Vec<u8>,
    limit: u64,
) -> Result<TxCheckStrings, EmitError> {
    Ok(TxCheckStrings {
        reference_message: append_static_bytes(image, REFERENCE_MESSAGE, limit)?,
        conflict_message: append_static_bytes(image, CONFLICT_MESSAGE, limit)?,
        aborted_message: append_static_bytes(image, ABORTED_MESSAGE, limit)?,
        unknown_message: append_static_bytes(image, UNKNOWN_MESSAGE, limit)?,
    })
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
fn load_low(function: &mut Function, src: u32, dst: u32) {
    lg(function, src);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(dst));
}
fn require_map(function: &mut Function, plan: &EmissionPlan, cell: u32, is_local: bool) {
    if is_local {
        lg(function, cell);
    } else {
        ic(function, cell as i32);
    }
    function.instruction(&Instruction::I32Load(mem32(0)));
    ic(function, TAG_DYNAMIC_MAP);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(function, plan);
    function.instruction(&Instruction::End);
}
fn require_i64(function: &mut Function, plan: &EmissionPlan, cell: u32) {
    lg(function, cell);
    function.instruction(&Instruction::I32Load(mem32(0)));
    ic(function, TAG_I64);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(function, plan);
    function.instruction(&Instruction::End);
}
/// `cell = find(map, key)` with a kind-3 rejection on a miss.
fn find_or_raise(
    function: &mut Function,
    plan: &EmissionPlan,
    find: u32,
    map: u32,
    key: u32,
) -> u32 {
    lg(function, map);
    ic(function, key as i32);
    function.instruction(&Instruction::Call(find));
    function.instruction(&Instruction::LocalTee(4));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(function, plan);
    function.instruction(&Instruction::End);
    4
}
fn raise_kind2(function: &mut Function, plan: &EmissionPlan, message: u32, len: usize) {
    ic(function, 2);
    ic(function, message as i32);
    ic(function, len as i32);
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

/// Emits `(request batch cell, response cell) -> response cell`. A request
/// that is not a numeric Batch, not the 5-pair plan template, or not marked
/// `transactional` returns the response unchanged; otherwise the reply's
/// `transaction` object decides between success and a kind-2 raise. Engine
/// reason payloads are never formatted into guest error messages.
pub(crate) fn emit_response_tx_check_helper(
    plan: &EmissionPlan,
    tx_plan: &TxCheckPlan,
    find_index: u32,
) -> Result<Function, EmitError> {
    // params: 0 request, 1 response; locals: region, plan pairs, find/flag
    // temp (4), transaction, spare, abort cell + one i64 code.
    let region: u32 = 2;
    let pairs: u32 = 3;
    let scratch: u32 = 4;
    let transaction: u32 = 5;
    let abort: u32 = 7;
    let code: u32 = 9; // i64 (after the 9 i32 slots)
    let strings = tx_plan.strings;
    let bases = plan.wrapper_bases();
    let ctx = bases.context;
    let mut function = Function::new([(7, ValType::I32), (1, ValType::I64)]);

    // hand-built/foreign requests are left to downstream behavior
    lg(&mut function, 0);
    function.instruction(&Instruction::I32Load(mem32(0)));
    ic(&mut function, BATCH_TAG);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    lg(&mut function, 1);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    load_low(&mut function, 0, region);
    lg(&mut function, region);
    function.instruction(&Instruction::I32Load(mem32(0)));
    ic(&mut function, TAG_DYNAMIC_MAP);
    function.instruction(&Instruction::I32Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    lg(&mut function, 1);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    load_low(&mut function, region, pairs);
    // plan pair 1 is `transactional`; only BOOL true opts in
    lg(&mut function, pairs);
    ic(&mut function, 48);
    function.instruction(&Instruction::I32Add);
    function.instruction(&Instruction::LocalSet(scratch));
    lg(&mut function, scratch);
    function.instruction(&Instruction::I32Load(mem32(0)));
    ic(&mut function, TAG_BOOL);
    function.instruction(&Instruction::I32Ne);
    lg(&mut function, scratch);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I64Eqz);
    function.instruction(&Instruction::I32Or);
    function.instruction(&Instruction::If(BlockType::Empty));
    lg(&mut function, 1);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);

    // decode the protocol-mode response and require `transaction`
    let find = |function: &mut Function, map: u32, key: u32| {
        find_or_raise(function, plan, find_index, map, key)
    };
    lg(&mut function, 1);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::I32WrapI64);
    function.instruction(&Instruction::LocalSet(region));
    lg(&mut function, 1);
    function.instruction(&Instruction::I32Load(mem32(4)));
    function.instruction(&Instruction::LocalSet(pairs));
    emit_context_init(&mut function, &bases, bases.output_cap);
    ic(&mut function, ctx as i32);
    ic(&mut function, KEY_MODE_PROTOCOL);
    function.instruction(&Instruction::I32Store(MemArg {
        offset: u64::from(CONTEXT_KEY_MODE_OFFSET),
        align: 2,
        memory_index: 0,
    }));
    ic(&mut function, ctx as i32);
    lg(&mut function, region);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_PTR_OFFSET)));
    ic(&mut function, ctx as i32);
    lg(&mut function, pairs);
    function.instruction(&Instruction::I32Store(mem32(CONTEXT_INPUT_LEN_OFFSET)));
    ic(&mut function, ctx as i32);
    function.instruction(&Instruction::Call(plan.decode_index));
    require_map(&mut function, plan, bases.scratch, false);
    ic(&mut function, bases.scratch as i32);
    function.instruction(&Instruction::LocalSet(scratch));
    let found = find(&mut function, scratch, 5);
    require_map(&mut function, plan, found, true);
    lg(&mut function, found);
    function.instruction(&Instruction::LocalSet(transaction));

    // `status` is mandatory, numeric and one of 0/1/2
    let found = find(&mut function, transaction, 1);
    require_i64(&mut function, plan, found);
    lg(&mut function, found);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalTee(code));
    function.instruction(&Instruction::I64Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    // committed: status is the outcome authority
    lg(&mut function, 1);
    function.instruction(&Instruction::Return);
    function.instruction(&Instruction::End);
    lg(&mut function, code);
    ic(&mut function, 2);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_kind2(
        &mut function,
        plan,
        strings.unknown_message,
        UNKNOWN_MESSAGE.len(),
    );
    function.instruction(&Instruction::End);
    lg(&mut function, code);
    ic(&mut function, 1);
    function.instruction(&Instruction::I64ExtendI32U);
    function.instruction(&Instruction::I64Ne);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);

    // aborted: prefer the numeric abort code, else the reason's fault code
    lg(&mut function, transaction);
    ic(&mut function, 3);
    function.instruction(&Instruction::Call(find_index));
    function.instruction(&Instruction::LocalTee(abort));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    lg(&mut function, transaction);
    ic(&mut function, 2);
    function.instruction(&Instruction::Call(find_index));
    function.instruction(&Instruction::LocalTee(abort));
    function.instruction(&Instruction::I32Eqz);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_decode_error(&mut function, plan);
    function.instruction(&Instruction::End);
    require_map(&mut function, plan, abort, true);
    let found = find(&mut function, abort, 0);
    require_i64(&mut function, plan, found);
    lg(&mut function, found);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalSet(code));
    function.instruction(&Instruction::Else);
    require_i64(&mut function, plan, abort);
    lg(&mut function, abort);
    function.instruction(&Instruction::I64Load(mem64(8)));
    function.instruction(&Instruction::LocalSet(code));
    function.instruction(&Instruction::End);

    lg(&mut function, code);
    ic(&mut function, CODE_TX_CONFLICT as i32);
    function.instruction(&Instruction::I64ExtendI32S);
    function.instruction(&Instruction::I64Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_kind2(
        &mut function,
        plan,
        strings.conflict_message,
        CONFLICT_MESSAGE.len(),
    );
    function.instruction(&Instruction::End);
    lg(&mut function, code);
    ic(&mut function, CODE_SKIP_ABORTED as i32);
    function.instruction(&Instruction::I64ExtendI32S);
    function.instruction(&Instruction::I64Eq);
    function.instruction(&Instruction::If(BlockType::Empty));
    raise_kind2(
        &mut function,
        plan,
        strings.reference_message,
        REFERENCE_MESSAGE.len(),
    );
    function.instruction(&Instruction::End);
    raise_kind2(
        &mut function,
        plan,
        strings.aborted_message,
        ABORTED_MESSAGE.len(),
    );
    lg(&mut function, 1);
    function.instruction(&Instruction::End);
    Ok(function)
}

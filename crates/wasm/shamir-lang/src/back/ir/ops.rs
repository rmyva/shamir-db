use crate::back::ir::ids::BlockId;
use crate::back::ir::ids::InstId;
use crate::back::ir::module::IrFunction;

/// Wasm-level value kinds; bool and every aggregate/optional value is an i32
/// (bool 0/1, aggregates are 16-byte cell pointers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    I32,
    I64,
    F64,
}

/// Integer arithmetic; the runtime applies the overflow, divide-by-zero and
/// MIN/-1 rules of the design and raises error kind 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// f64 arithmetic with IEEE semantics (NaN rules of the design).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// The six numeric casts with their checked ranges enforced by the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastOp {
    ToI64FromI32,
    ToF64FromI32,
    ToF64FromI64,
    ToI32FromI64,
    ToI32FromF64,
    ToI64FromF64,
}

/// Runtime cell tag numbers (mirror `back::runtime::mem::cell::CellTag` values).
pub mod cell_tag {
    pub const NULL: u32 = 1;
    pub const BOOL: u32 = 2;
    pub const I64: u32 = 4;
    pub const STRING: u32 = 6;
    pub const BYTES: u32 = 7;
    pub const LIST: u32 = 8;
    pub const RECORD: u32 = 9;
    /// In-memory batch cell: payload low32 points at a 32-byte region of two
    /// inline cells (plan root dynamic map, alias registry LIST).
    pub const BATCH: u32 = 11;
    pub const DYNAMIC_MAP: u32 = 14;
}

/// Direct database host operation of a stage-2 intrinsic call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DbOp {
    /// `db_get(table, key)`: optional record (missing row is null).
    Get,
    /// `db_insert(table, document)`: the stored record.
    Insert,
    /// `db_query(table, filter)`: list of records (null filter means all).
    Query,
}

/// The string and list operations carried out by generated guest helpers.
/// Operands are cell pointers, `i32` indices and `i32` lengths; the result is
/// an `i32` cell pointer (a number for `CharLen`). Out-of-range arguments and
/// size caps raise kind 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GuestOp {
    /// `(string)`: its code points.
    CharLen,
    /// `(left, right)`: two strings or two byte strings joined.
    Concat,
    /// `(string, index)`: the code point at `index` as a string.
    CharAt,
    /// `(string, start, len)` in code points.
    Slice,
    /// `(string)`: its code points reversed.
    TextReverse,
    /// `(left, right)`: two lists joined.
    ListJoin,
    /// `(list, start, len)`.
    ListSlice,
    /// `(list, index, element cell)`: a copy with one element replaced.
    ListSet,
    /// `(list)`.
    ListReverse,
    /// `(list)` of integer cells, ascending.
    SortInt,
    /// `(list)` of f64 cells, ascending with NaN last.
    SortFloat,
    /// `(list)` of string cells, in UTF-8 byte order.
    SortText,
    /// `(list, element cell)`: the list with one more element, written into
    /// spare capacity when this value is its longest user.
    ListPush,
    /// `(list, captures)`: the lambda applied to every element.
    Map {
        lambda: u32,
        element: ValueShape,
        result: ValueShape,
    },
    /// `(list, captures)`: the elements the lambda keeps.
    Filter { lambda: u32, element: ValueShape },
    /// `(list, initial cell, captures)`: the result cell of the fold; with
    /// `ValueShape::Cell` the accumulator itself.
    Fold {
        lambda: u32,
        element: ValueShape,
        acc: ValueShape,
    },
    /// `(list, captures)`: sorted by a comparator lambda.
    SortBy { lambda: u32, element: ValueShape },
}

/// How a value sits in a 16-byte cell and which wasm value a lambda takes or
/// returns for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ValueShape {
    I32,
    I64,
    Bool,
    F64,
    /// An aggregate or optional value: the lambda sees the cell pointer.
    Cell,
}

impl GuestOp {
    /// The number of i32 operands.
    pub fn arity(self) -> usize {
        match self {
            GuestOp::CharLen
            | GuestOp::TextReverse
            | GuestOp::ListReverse
            | GuestOp::SortInt
            | GuestOp::SortFloat
            | GuestOp::SortText => 1,
            GuestOp::Concat
            | GuestOp::CharAt
            | GuestOp::ListJoin
            | GuestOp::ListPush
            | GuestOp::Map { .. }
            | GuestOp::Filter { .. }
            | GuestOp::SortBy { .. } => 2,
            GuestOp::Slice | GuestOp::ListSlice | GuestOp::ListSet | GuestOp::Fold { .. } => 3,
        }
    }

    /// The IR function index of the lambda the helper calls, if it calls one.
    pub fn lambda(self) -> Option<u32> {
        match self {
            GuestOp::Map { lambda, .. }
            | GuestOp::Filter { lambda, .. }
            | GuestOp::Fold { lambda, .. }
            | GuestOp::SortBy { lambda, .. } => Some(lambda),
            _ => None,
        }
    }

    /// True iff the helper raises the size-cap message.
    pub fn checks_size(self) -> bool {
        matches!(
            self,
            GuestOp::Concat
                | GuestOp::SortInt
                | GuestOp::SortFloat
                | GuestOp::SortText
                | GuestOp::SortBy { .. }
        )
    }
}

/// One typed IR instruction. Operand `InstId`s must live in the same block.
#[derive(Clone, Debug, PartialEq)]
pub enum InstKind {
    ConstI32(i32),
    ConstI64(i64),
    /// Raw IEEE bit pattern of an f64 constant.
    ConstF64(u64),
    /// Static-image offset of a prebuilt 16-byte cell -> I32 address.
    StaticCell(u32),
    LocalGet(u32),
    /// Pops the operand value into the slot.
    LocalSet(u32),
    /// Integer arithmetic; `width` is I32 or I64 only.
    CheckedArith {
        op: ArithOp,
        width: ValueKind,
        left: InstId,
        right: InstId,
    },
    FloatArith {
        op: FloatOp,
        left: InstId,
        right: InstId,
    },
    FloatNeg(InstId),
    /// Comparison; result is I32 0/1. `width` may be F64.
    Compare {
        op: CmpOp,
        width: ValueKind,
        left: InstId,
        right: InstId,
    },
    Cast {
        op: CastOp,
        value: InstId,
    },
    BoolNot(InstId),
    /// I32 -> I64 sign-extend.
    SExtend64(InstId),
    /// I64 -> I32 wrap; used only where values are compiler-guaranteed to fit.
    I32WrapI64(InstId),
    /// I64 raw bits -> F64.
    F64FromBits(InstId),
    /// Operand I64; allocates a zeroed cell with tag I64 and payload = operand
    /// -> I32 cell pointer.
    CellAllocI64(InstId),
    /// Operand I32 (0/1); cell tag BOOL, payload = operand zero-extended.
    CellAllocBool(InstId),
    /// Operand F64; cell tag F64, payload = operand bits.
    CellAllocF64(InstId),
    /// Allocates a cell with tag RECORD, aux = field_count and payload =
    /// `(descriptor_offset as u64) << 32 | region_offset`; -> I32 cell pointer.
    RecordCell {
        region: InstId,
        descriptor: u32,
        field_count: u32,
    },
    /// Allocate one zeroed 16-byte cell with the tag -> I32.
    CellAlloc {
        tag: u32,
    },
    /// Operand i32 count -> allocate `count * 16` zeroed bytes -> I32.
    CellsAlloc(InstId),
    /// -> I64
    CellLoadPayload(InstId),
    /// `value` is I32.
    CellStoreAux {
        cell: InstId,
        value: InstId,
    },
    /// `value` is I64.
    CellStorePayload {
        cell: InstId,
        value: InstId,
    },
    /// Copy tag/aux/payload, `dest <- source`.
    CellCopyTo {
        dest: InstId,
        source: InstId,
    },
    /// Copies `count` 16-byte cells from the `source` region to the `dest`
    /// region through the M1 runtime copy helper; void.
    CellsCopy {
        dest: InstId,
        source: InstId,
        count: InstId,
    },
    /// -> I32 0/1 (tag == NULL).
    CellIsNull(InstId),
    /// Explicit value id for aggregate bindings: re-yields `value` (I32 cell
    /// id) after intervening value-less stores.
    CellPass(InstId),
    /// -> I32 (same pointer); runtime raises kind 2 when null.
    CellUnwrap(InstId),
    /// Bounds-checked against aux; runtime raises kind 2; -> I32.
    CellElemPtr {
        base: InstId,
        index: InstId,
    },
    /// UNCHECKED `base + index * 16`; lowering-only, compiler-proven in range.
    CellSlot {
        base: InstId,
        index: InstId,
    },
    /// -> I32 (aux of string/bytes/list cell).
    CellLen(InstId),
    /// A call of one generated guest helper over `op.arity()` i32 operands
    /// -> I32.
    GuestOp {
        op: GuestOp,
        args: Vec<InstId>,
    },
    /// -> I32 (-1/0/1) over string/bytes payloads, generated helper.
    BytesCompare {
        left: InstId,
        right: InstId,
    },
    /// -> I32 0/1, generated equality helper for `eq_shapes[shape]`.
    StructEq {
        shape: u32,
        left: InstId,
        right: InstId,
    },
    /// Stage-2 direct database call: encodes the `arg` cell, calls the host
    /// import for `op` with the `table` string cell, decodes the answer and
    /// projects it through `IrModule::type_nodes[result]` with decode-class
    /// (kind 3) failures -> I32 cell pointer of the typed result.
    DbCall {
        op: DbOp,
        table: InstId,
        arg: InstId,
        result: u32,
    },
    /// Checked stored procedure call; the expected descriptor and arbitrary target name are static cells.
    CallChecked {
        name: InstId,
        signature: InstId,
        args: InstId,
        result: u32,
    },
    /// Qualified pure builtin through the `scalar_call` import: `name` is a
    /// static cell of the canonical name, `args` a list cell; the decoded
    /// reply is projected through `IrModule::type_nodes[result]`.
    ScalarCall {
        name: InstId,
        args: InstId,
        result: u32,
    },
    /// Appends one `(alias, entry)` operation to an immutable batch plan and
    /// returns the new plan (kind-2 failure on an invalid or duplicate alias
    /// or a 51st operation) -> I32 cell pointer.
    BatchAppend {
        batch: InstId,
        alias: InstId,
        entry: InstId,
    },
    /// Resolves a field-name STRING cell to its published FieldId through the
    /// guest dictionary (db_dictionary/db_touch_fields) -> I64.
    FieldIdOf {
        name: InstId,
    },
    /// Looks up an alias STRING cell in an in-memory Batch cell's alias list
    /// and returns its 0-based operation slot -> I64 (alias failure kind 2).
    QuerySlot {
        batch: InstId,
        alias: InstId,
    },
    /// Copies a Batch cell plan with request id parsed from a decimal string
    /// cell (trailing ASCII digits; no digits => 0) -> new Batch cell I32.
    BatchId {
        batch: InstId,
        id: InstId,
    },
    /// Converts a language value/record cell into a DVal-shaped cell tree:
    /// dynamic maps keyed by canonical K(F) BYTES key cells, lists recur, and
    /// executable FilterValue marker maps are pre-encoded as tag-10 cells -> I32.
    NormalizeDocument {
        value: InstId,
    },
    /// Encodes a language document cell into one BIN records payload (DVal
    /// MessagePack bytes) -> BYTES cell I32.
    EncodeDocument {
        value: InstId,
    },
    /// Wraps a language value cell as a numeric FilterValue cell -> I32
    /// (prebuilt DynamicMap markers pass through; scalars/lists are tagged).
    ToFilterValue {
        value: InstId,
    },
    ResponseAffected {
        response: InstId,
        alias: InstId,
    },
    /// Encodes the request plan, calls the host `db_execute` import and
    /// returns an opaque response cell holding the raw answer bytes -> I32.
    DbExecute {
        request: InstId,
    },
    /// Looks `alias` up in a response and projects its `records` list through
    /// `IrModule::type_nodes[result]` with decode-class (kind 3) failures; a
    /// missing alias reads as null -> I32 cell pointer.
    ResponseGet {
        response: InstId,
        alias: InstId,
        result: u32,
    },
    /// `callee` indexes `IrModule::functions`; args in order.
    Call {
        callee: u32,
        args: Vec<InstId>,
    },
    Drop(InstId),
}

/// Block terminator; every block ends in exactly one. The structure of the
/// source (where arms meet, where a loop leaves and continues) is recorded
/// here by the lowering, never guessed from block numbers.
#[derive(Clone, Debug, PartialEq)]
pub enum Terminator {
    Return(Option<InstId>),
    /// User throw: kind 1, message is a string cell.
    TrapCell(InstId),
    Branch(BlockId),
    /// Two-way split. Arms that fall through meet at `join` (`None`: both
    /// arms leave); `else_ == join` is an `if` without `else`.
    BranchIf {
        cond: InstId,
        then: BlockId,
        else_: BlockId,
        join: Option<BlockId>,
    },
    /// Exit test of the innermost loop: `cond == exit_on` leaves to `exit`,
    /// otherwise `body` runs. `latch` is the `continue` target when that is
    /// not the loop header.
    LoopTest {
        cond: InstId,
        exit_on: bool,
        body: BlockId,
        exit: BlockId,
        latch: Option<BlockId>,
    },
    Unreachable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Plain,
    /// Loop blocks carry their region id in `IrBlock::region` (Some).
    Loop,
}

/// Value kind produced by one instruction, or `None` when it produces no
/// value. `function` supplies the slot space for `LocalGet`; `functions`
/// supplies callee signatures for `Call`.
pub(crate) fn inst_result_kind(
    kind: &InstKind,
    function: &IrFunction,
    functions: &[IrFunction],
) -> Option<ValueKind> {
    match kind {
        InstKind::ConstI32(_)
        | InstKind::StaticCell(_)
        | InstKind::CellAlloc { .. }
        | InstKind::CellsAlloc(_)
        | InstKind::CellIsNull(_)
        | InstKind::CellPass(_)
        | InstKind::CellUnwrap(_)
        | InstKind::CellElemPtr { .. }
        | InstKind::CellSlot { .. }
        | InstKind::CellLen(_)
        | InstKind::GuestOp { .. }
        | InstKind::BytesCompare { .. }
        | InstKind::StructEq { .. }
        | InstKind::BoolNot(_)
        | InstKind::I32WrapI64(_)
        | InstKind::CellAllocI64(_)
        | InstKind::CellAllocBool(_)
        | InstKind::CellAllocF64(_)
        | InstKind::RecordCell { .. }
        | InstKind::DbCall { .. }
        | InstKind::CallChecked { .. }
        | InstKind::ScalarCall { .. }
        | InstKind::BatchAppend { .. }
        | InstKind::BatchId { .. }
        | InstKind::NormalizeDocument { .. }
        | InstKind::EncodeDocument { .. }
        | InstKind::ToFilterValue { .. }
        | InstKind::ResponseAffected { .. }
        | InstKind::DbExecute { .. }
        | InstKind::ResponseGet { .. }
        | InstKind::Compare { .. } => Some(ValueKind::I32),
        // SExtend64 emits I64ExtendI32S, so it produces an I64.
        InstKind::ConstI64(_)
        | InstKind::CellLoadPayload(_)
        | InstKind::SExtend64(_)
        | InstKind::FieldIdOf { .. }
        | InstKind::QuerySlot { .. } => Some(ValueKind::I64),
        InstKind::ConstF64(_) | InstKind::FloatNeg(_) | InstKind::F64FromBits(_) => {
            Some(ValueKind::F64)
        }
        InstKind::LocalGet(slot) => local_slot_kind(*slot, function),
        InstKind::CheckedArith { width, .. } => Some(*width),
        InstKind::FloatArith { .. } => Some(ValueKind::F64),
        InstKind::Cast { op, .. } => Some(cast_result(*op)),
        InstKind::Call { callee, .. } => functions.get(*callee as usize).and_then(|f| f.result),
        InstKind::LocalSet(_)
        | InstKind::CellStoreAux { .. }
        | InstKind::CellStorePayload { .. }
        | InstKind::CellCopyTo { .. }
        | InstKind::CellsCopy { .. }
        | InstKind::Drop(_) => None,
    }
}

/// Slot space: parameters first, then locals continuing after the last param.
pub(crate) fn local_slot_kind(slot: u32, function: &IrFunction) -> Option<ValueKind> {
    let params = u32::try_from(function.params.len()).ok()?;
    if slot < params {
        function.params.get(slot as usize).copied()
    } else {
        let local_index = slot.checked_sub(params)?;
        function.locals.get(local_index as usize).copied()
    }
}

/// The one list of instruction operands, for the read and the rewrite walk.
macro_rules! for_each_operand {
    ($kind:expr, $visit:ident) => {
        match $kind {
            InstKind::CheckedArith { left, right, .. }
            | InstKind::FloatArith { left, right, .. }
            | InstKind::Compare { left, right, .. } => {
                $visit(left);
                $visit(right);
            }
            InstKind::FloatNeg(value)
            | InstKind::Cast { value, .. }
            | InstKind::BoolNot(value)
            | InstKind::SExtend64(value)
            | InstKind::I32WrapI64(value)
            | InstKind::F64FromBits(value)
            | InstKind::CellAllocI64(value)
            | InstKind::CellAllocBool(value)
            | InstKind::CellAllocF64(value)
            | InstKind::CellsAlloc(value)
            | InstKind::CellLoadPayload(value)
            | InstKind::CellIsNull(value)
            | InstKind::CellPass(value)
            | InstKind::CellUnwrap(value)
            | InstKind::CellLen(value)
            | InstKind::Drop(value) => $visit(value),
            InstKind::CellStoreAux { cell, value } | InstKind::CellStorePayload { cell, value } => {
                $visit(cell);
                $visit(value);
            }
            InstKind::CellCopyTo { dest, source } => {
                $visit(dest);
                $visit(source);
            }
            InstKind::CellsCopy {
                dest,
                source,
                count,
            } => {
                $visit(dest);
                $visit(source);
                $visit(count);
            }
            InstKind::CellElemPtr { base, index } | InstKind::CellSlot { base, index } => {
                $visit(base);
                $visit(index);
            }
            InstKind::BytesCompare { left, right } | InstKind::StructEq { left, right, .. } => {
                $visit(left);
                $visit(right);
            }
            InstKind::RecordCell { region, .. } => $visit(region),
            InstKind::DbCall { table, arg, .. } => {
                $visit(table);
                $visit(arg);
            }
            InstKind::CallChecked {
                name,
                signature,
                args,
                ..
            } => {
                $visit(name);
                $visit(signature);
                $visit(args);
            }
            InstKind::ScalarCall { name, args, .. } => {
                $visit(name);
                $visit(args);
            }
            InstKind::BatchAppend {
                batch,
                alias,
                entry,
            } => {
                $visit(batch);
                $visit(alias);
                $visit(entry);
            }
            InstKind::FieldIdOf { name } => $visit(name),
            InstKind::QuerySlot { batch, alias } | InstKind::BatchId { batch, id: alias } => {
                $visit(batch);
                $visit(alias);
            }
            InstKind::NormalizeDocument { value }
            | InstKind::EncodeDocument { value }
            | InstKind::ToFilterValue { value } => $visit(value),
            InstKind::DbExecute { request } => $visit(request),
            InstKind::ResponseAffected { response, alias } => {
                $visit(response);
                $visit(alias);
            }
            InstKind::ResponseGet {
                response, alias, ..
            } => {
                $visit(response);
                $visit(alias);
            }
            InstKind::Call { args, .. } | InstKind::GuestOp { args, .. } => {
                for arg in args {
                    $visit(arg);
                }
            }
            // LocalSet pops implicitly; its value check uses the preceding inst.
            InstKind::ConstI32(_)
            | InstKind::ConstI64(_)
            | InstKind::ConstF64(_)
            | InstKind::StaticCell(_)
            | InstKind::LocalGet(_)
            | InstKind::LocalSet(_)
            | InstKind::CellAlloc { .. } => {}
        }
    };
}

/// Appends every operand `InstId` of one instruction to `out`.
pub(crate) fn inst_operands(kind: &InstKind, out: &mut Vec<InstId>) {
    let mut visit = |id: &InstId| out.push(*id);
    for_each_operand!(kind, visit);
}

/// Rewrites every operand `InstId` of one instruction.
pub(crate) fn inst_operands_mut(kind: &mut InstKind, mut visit: impl FnMut(&mut InstId)) {
    for_each_operand!(kind, visit);
}

/// Appends every branch target of one terminator to `out`.
pub(crate) fn terminator_targets(terminator: &Terminator, out: &mut Vec<u32>) {
    match terminator {
        Terminator::Branch(target) => out.push(target.0),
        Terminator::BranchIf { then, else_, .. } => {
            out.push(then.0);
            out.push(else_.0);
        }
        Terminator::LoopTest { body, exit, .. } => {
            out.push(body.0);
            out.push(exit.0);
        }
        Terminator::Return(_) | Terminator::TrapCell(_) | Terminator::Unreachable => {}
    }
}

fn cast_result(op: CastOp) -> ValueKind {
    match op {
        CastOp::ToI64FromI32 | CastOp::ToI64FromF64 => ValueKind::I64,
        CastOp::ToF64FromI32 | CastOp::ToF64FromI64 => ValueKind::F64,
        CastOp::ToI32FromI64 | CastOp::ToI32FromF64 => ValueKind::I32,
    }
}

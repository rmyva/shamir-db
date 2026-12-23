//! The resolved function/type index plan of one compiled module plus the
//! standalone (no user code) runtime module emission; split out of
//! `module.rs` so the planner stays under its size budget.

use wasm_encoder::{Encode, Function};

use thiserror::Error;

use super::abi::{NullCell, WrapperBases};
use super::call_wrapper::emit_call_wrapper;
use crate::api::Span;
use crate::back::emit::core::helpers::ordered_helper_functions;
use crate::back::emit::support::assemble::{assemble, ModuleImage};
use crate::back::emit::support::db::TxCheckPlan;
use crate::back::emit::support::workspace::{
    compute_workspace, validate_caps, validate_cell_codec,
};
use crate::back::ir::{DbOp, GuestOp};
use crate::back::runtime::{
    emit_allocator, emit_error_raiser, RuntimeCaps, RuntimeError, KEY_MODE_RECORD, STATIC_START,
};
use crate::front::CompileBudget;

/// Emitted code-section budget (design's runtime-code cap; static data has
/// its own 4 MiB cap below).
pub(crate) const CODE_BUDGET_BYTES: u64 = 64 * 1_024;

/// Emission failure for the compiled (IR-driven) module path.
#[derive(Debug, Error)]
pub enum EmitError {
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    #[error("helper dependency order rejected")]
    HelperOrder(#[from] super::helpers::HelperOrderError),
    #[error("limit {code} exceeded: limit {limit}, observed {observed}")]
    LimitExceeded {
        code: &'static str,
        limit: u64,
        observed: u64,
    },
    #[error("internal invariant: {0}")]
    Internal(&'static str),
}

/// Resolved function indices and type indices of one compiled module; also
/// consumed by the scalar call-bridge wrapper (abi extension).
pub(crate) struct EmissionPlan {
    pub helper_count: u32,
    pub raise_index: u32,
    pub alloc_index: u32,
    pub decode_index: u32,
    pub encode_index: u32,
    /// The `shamir_call` export (call wrapper).
    pub wrapper_index: u32,
    /// First user-function index (IR call order).
    pub users_base: u32,
    /// First generated equality helper (bytes compare at `eq_base + 0`).
    pub eq_base: u32,
    pub user_count: u32,
    pub eq_count: u32,
    /// Runtime byte-compare helper index.
    pub compare_index: u32,
    /// Runtime cell-copy helper index (M1 graph root), called by `CellsCopy`.
    pub copy_cells_index: u32,
    /// Type index shared by every equality helper (`[i32,i32] -> [i32]`).
    pub eq_type_index: u32,
    /// Type index shared by projection helpers (`[i32] -> [i32]`).
    pub projection_type_index: u32,
    /// Type index per user function, in IR order.
    pub user_type_indices: Vec<u32>,
    pub checked_call_index: Option<u32>,
    /// Qualified-builtin helper (`None` when no builtin is called).
    pub scalar_call_index: Option<u32>,
    /// Stage-2 database operation helpers.
    pub db_helpers: Vec<(DbOp, u32)>,

    /// Decode-class projection helper per distinct database result node:
    /// `(node index, fn index)`.
    pub db_projection_indices: Vec<(u32, u32)>,
    /// Typed builder helper function indices (`None` when unused).
    pub batch_append_index: Option<u32>,
    pub db_execute_index: Option<u32>,
    pub response_get_index: Option<u32>,
    pub response_affected_index: Option<u32>,
    pub skip_check_index: Option<u32>,
    /// Emits the transaction outcome check, when this module reaches `batch_tx`.
    pub tx_check_plan: Option<TxCheckPlan>,
    /// Deep-copies a decoded document tree onto the heap (`response_rows`).
    pub clone_doc_index: Option<u32>,
    /// Guest dictionary plumbing (`None` when the module never touches it).
    pub dict_import_dictionary: Option<u32>,
    pub dict_import_touch: Option<u32>,
    pub dict_import_refresh: Option<u32>,
    pub alias_find_index: Option<u32>,
    pub dynmap_find_int_index: Option<u32>,
    pub dict_ensure_index: Option<u32>,
    pub dict_merge_index: Option<u32>,
    pub dict_resolve_index: Option<u32>,
    pub dict_name_index: Option<u32>,
    pub convert_doc_index: Option<u32>,
    pub normalize_doc_index: Option<u32>,
    pub encode_doc_index: Option<u32>,
    pub filter_value_index: Option<u32>,
    pub query_slot_index: Option<u32>,
    pub batch_id_index: Option<u32>,
    /// String and list helpers the module calls, in `GuestOp` order.
    pub guest_ops: Vec<(GuestOp, u32)>,
    /// Static message/key addresses the builder helpers raise or look up
    /// (0 when the module has no builder instructions).
    pub msg_alias: u32,
    pub msg_bound: u32,
    pub msg_arg: u32,
    /// Static kind-2 message raised by every dictionary failure path.
    pub msg_dict_error: u32,
    /// Static kind-2 message raised by the guarded skip check (0 when the
    /// module has no guarded references).
    pub msg_skipped: u32,
    /// First generated projection helper (`eq_base + 1 + eq_count`).
    /// Projection helper per distinct type node: `(node index, fn index)` in
    /// the deterministic first-use order of the nodes.
    pub projection_indices: Vec<(u32, u32)>,
    pub(crate) bases: WrapperBases,
}
impl EmissionPlan {
    pub(crate) fn wrapper_bases(&self) -> WrapperBases {
        self.bases
    }
    pub(crate) fn checked_call_index(&self) -> Option<u32> {
        self.checked_call_index
    }
    pub(crate) fn guest_op_index(&self, op: GuestOp) -> Option<u32> {
        self.guest_ops
            .iter()
            .find(|(candidate, _)| *candidate == op)
            .map(|(_, index)| *index)
    }
}

/// Encoded body size of one function (its single-function code section
/// entry, without the section header).
pub(crate) fn body_bytes(function: &Function) -> u64 {
    let mut bytes = Vec::new();
    function.encode(&mut bytes);
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// Charges work against the shared pipeline budget, mapping a fuel overflow
/// onto the emission limit error (finding 19).
pub(crate) fn charge_work(budget: &mut CompileBudget, amount: u64) -> Result<(), EmitError> {
    if budget.charge(amount, Span::source_start()).is_err() {
        return Err(EmitError::LimitExceeded {
            code: "B001",
            limit: budget.limit(),
            observed: budget.spent().saturating_add(amount),
        });
    }
    Ok(())
}

/// ABSOLUTE static address of one image offset (`STATIC_START + offset`);
/// shared with the projection module's baking helpers.
pub(crate) fn static_address(offset: u64) -> Result<u32, EmitError> {
    let addr = STATIC_START
        .checked_add(offset)
        .ok_or(EmitError::Internal("static address overflow"))?;
    if addr > i32::MAX as u64 {
        return Err(EmitError::Internal("static address exceeds i32"));
    }
    u32::try_from(addr).map_err(|_| EmitError::Internal("static address exceeds i32"))
}

/// Assembles the M1 runtime module in the record key mode (map keys are
/// UTF-8 strings), matching every existing caller.
pub fn emit_runtime_module(
    static_bytes: &[u8],
    caps: RuntimeCaps,
) -> Result<Vec<u8>, RuntimeError> {
    emit_runtime_module_with_key_mode(static_bytes, caps, KEY_MODE_RECORD)
}

/// Assembles the M1 runtime module with an explicit context-map key mode
/// (0 record strings, 1 protocol unsigned integers, 2 document BIN keys),
/// stored at `CONTEXT_KEY_MODE_OFFSET` before decode and before encode.
pub(crate) fn emit_runtime_module_with_key_mode(
    static_bytes: &[u8],
    caps: RuntimeCaps,
    key_mode: i32,
) -> Result<Vec<u8>, RuntimeError> {
    validate_caps(&caps)?;
    let null_cell = validate_cell_codec()?;

    let static_len = u64::try_from(static_bytes.len()).unwrap_or(u64::MAX);
    let workspace = compute_workspace(static_len, &caps)?;

    let (helper_functions, decode_index, encode_index, _compare_index, _copy_cells_index) =
        ordered_helper_functions(workspace.scratch, workspace.sort_base, caps, false, 1)?;
    let helper_count = helper_functions.len() as u32;
    let error_raiser_index = 1 + helper_count;
    let alloc_index = error_raiser_index + 1;
    let call_index = alloc_index + 1;

    let mut tag_bytes = [0; 4];
    tag_bytes.copy_from_slice(&null_cell[0..4]);
    let mut aux_bytes = [0; 4];
    aux_bytes.copy_from_slice(&null_cell[4..8]);
    let mut payload_bytes = [0; 8];
    payload_bytes.copy_from_slice(&null_cell[8..16]);
    let null_cell_tag = u32::from_le_bytes(tag_bytes) as i32;
    let null_cell_aux = u32::from_le_bytes(aux_bytes) as i32;
    let null_cell_payload = i64::from_le_bytes(payload_bytes);

    let output_cap =
        i32::try_from(caps.output_bytes).map_err(|_| RuntimeError::RuntimeTooLarge {
            limit: i32::MAX as u64,
            observed: caps.output_bytes,
        })? as u32;
    let image = ModuleImage {
        static_bytes: static_bytes.to_vec(),
        helper_functions,
        error_raiser: emit_error_raiser(0, workspace.context_base),
        allocator: emit_allocator(workspace.layout, 0, 0),
        wrapper: emit_call_wrapper(
            decode_index,
            encode_index,
            alloc_index,
            error_raiser_index,
            WrapperBases {
                context: workspace.context_base,
                frame: workspace.frame_base,
                cell: workspace.cell_base,
                null: workspace.cell_base,
                scratch: workspace.scratch,
                output_cap,
            },
            NullCell {
                tag: null_cell_tag,
                aux: null_cell_aux,
                payload: null_cell_payload,
            },
            key_mode,
        ),
        user_functions: Vec::new(),
        eq_functions: Vec::new(),
        projection_functions: Vec::new(),
        alloc_index,
        call_index,
        extra_types: Vec::new(),
        heap_base: workspace.layout.heap_base,
        layout: workspace.layout,
        db_imports: Vec::new(),
        db_projection_functions: Vec::new(),
        db_call_functions: Vec::new(),
        checked_call_functions: Vec::new(),
        scalar_call_functions: Vec::new(),
    };
    let (bytes, code_len) = assemble(&image)?;
    if code_len > CODE_BUDGET_BYTES {
        return Err(RuntimeError::RuntimeTooLarge {
            limit: CODE_BUDGET_BYTES,
            observed: code_len,
        });
    }
    Ok(bytes)
}

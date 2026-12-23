pub(crate) const FRAME_BYTES: u32 = 32;
pub(crate) const FRAME_COUNT: u32 = 2_048;
pub(crate) const CONTEXT_INPUT_PTR_OFFSET: u32 = 0;
pub(crate) const CONTEXT_INPUT_LEN_OFFSET: u32 = 4;
pub(crate) const CONTEXT_OUTPUT_PTR_OFFSET: u32 = 8;
pub(crate) const CONTEXT_OUTPUT_LEN_OFFSET: u32 = 12;
pub(crate) const CONTEXT_FRAME_BASE_OFFSET: u32 = 36;
pub(crate) const CONTEXT_CELL_BASE_OFFSET: u32 = 40;
pub(crate) const CONTEXT_SCRATCH_OFFSET: u32 = 44;
pub(crate) const CONTEXT_RESERVED_OFFSET: u32 = 48;
/// Reserved runtime bookkeeping cell (4 bytes) for the active recursive
/// frame count. It sits immediately above the zero-filled prefix
/// `[0, CONTEXT_RESERVED_OFFSET)` and below `CONTEXT_OUTPUT_CAP_OFFSET`, so
/// context re-initialisation preserves it across database helpers.
pub(crate) const CONTEXT_RECURSION_DEPTH_OFFSET: u32 = 48;
/// Output-buffer capacity in bytes, written by the wrapper before encoding;
/// `emit_append_byte` reads it as the defensive append bound.
pub(crate) const CONTEXT_OUTPUT_CAP_OFFSET: u32 = 52;
/// Nonzero while the DTO serializer runs (the `db_execute` request): dynamic
/// maps keep their insertion order instead of the canonical key order, because
/// the server executes independent batch queries in the order of the encoded
/// map. Set and cleared by the execute helper around the encoder call.
pub(crate) const CONTEXT_KEEP_ORDER_OFFSET: u32 = 60;
/// Context-map key grammar mode selected by the caller's schema: 0 record
/// (string keys), 1 protocol (unsigned integer keys), 2 document (canonical
/// `K(F)` BIN keys). Sits inside the 96-byte header above the zero-filled
/// prefix, so `emit_context_init` and the wrapper fills (which zero only
/// `[0, CONTEXT_RESERVED_OFFSET)`) preserve it across helper re-inits; every
/// decode/encode phase caller stores the mode before calling the codec.
pub(crate) const CONTEXT_KEY_MODE_OFFSET: u32 = 64;
pub(crate) const KEY_MODE_RECORD: i32 = 0;
pub(crate) const KEY_MODE_PROTOCOL: i32 = 1;
pub(crate) const KEY_MODE_DOCUMENT: i32 = 2;
/// Guest dictionary merge state pointer (0 = no dictionary loaded); it sits
/// inside the 96-byte header above the zero-filled prefix, so
/// `emit_context_init` and the wrapper fills preserve it across helper
/// re-inits. The wrappers store 0 at every invocation prologue.
pub(crate) const CONTEXT_DICTIONARY_STATE_OFFSET: u32 = 68;
/// Header bytes reserved at the workspace start below the frame stack. Frame
/// zero sits at `frame_base - FRAME_BYTES`, so `frame_base` stored in the
/// context must stay at least `CONTEXT_HEADER_BYTES` above the workspace
/// start or the root frame would clobber the header (root cell pointer).
pub(crate) const CONTEXT_HEADER_BYTES: u32 = 96;

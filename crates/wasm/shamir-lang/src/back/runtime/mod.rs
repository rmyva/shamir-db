mod codec;
mod error;
mod list;
mod mem;
#[cfg(test)]
mod tests;
mod text;

pub(crate) use codec::{
    emit_append_byte, emit_check_range, emit_compare_bytes, emit_copy_cells, emit_decode_root,
    emit_encode_root, emit_read_be, emit_read_byte, emit_store_cell, emit_validate_utf8,
    DecodeEmit, EncodeEmit,
};
pub(crate) use codec::{
    CONTEXT_CELL_BASE_OFFSET, CONTEXT_DICTIONARY_STATE_OFFSET, CONTEXT_FRAME_BASE_OFFSET,
    CONTEXT_HEADER_BYTES, CONTEXT_INPUT_LEN_OFFSET, CONTEXT_INPUT_PTR_OFFSET,
    CONTEXT_KEEP_ORDER_OFFSET, CONTEXT_KEY_MODE_OFFSET, CONTEXT_OUTPUT_CAP_OFFSET,
    CONTEXT_OUTPUT_LEN_OFFSET, CONTEXT_OUTPUT_PTR_OFFSET, CONTEXT_RECURSION_DEPTH_OFFSET,
    CONTEXT_RESERVED_OFFSET, CONTEXT_SCRATCH_OFFSET, FRAME_BYTES, FRAME_COUNT, KEY_MODE_DOCUMENT,
    KEY_MODE_PROTOCOL, KEY_MODE_RECORD,
};
pub(crate) use error::emit_error_raiser;
pub use error::RuntimeError;
pub(crate) use list::{
    emit_filter, emit_fold, emit_list_join, emit_list_push, emit_list_reverse, emit_list_set,
    emit_list_slice, emit_map, emit_sort, SortKey,
};
pub(crate) use mem::alloc::emit_allocator;
pub(crate) use mem::cell::{Cell, CellTag};
pub use mem::layout::RuntimeCaps;
pub(crate) use mem::layout::{Layout, MAX_ADDRESS, MAX_STATIC_BYTES, PAGE_BYTES, STATIC_START};
pub(crate) use text::{emit_char_at, emit_char_len, emit_concat, emit_slice, emit_text_reverse};

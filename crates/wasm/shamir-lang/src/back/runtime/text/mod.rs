//! Guest helpers of the string operations. A string or bytes cell keeps its
//! length in the aux word and its data address in the payload.

mod char_at;
mod char_len;
mod concat;
mod reverse;
mod slice;

pub(crate) use char_at::emit_char_at;
pub(crate) use char_len::emit_char_len;
pub(crate) use concat::emit_concat;
pub(crate) use reverse::emit_text_reverse;
pub(crate) use slice::emit_slice;

//! What the caller reads: the reply of the server in the named form, or a
//! refusal of this listener in the same form. And what ends without a reply.

mod held;
mod page_id;
mod refusal;

pub(in crate::engine::server::jack) use held::{Held, HeldKind};
pub(in crate::engine::server::jack) use page_id::cursor_of_page;
pub(in crate::engine::server::jack) use refusal::{
    escaped_len, not_applied, Refusal, MAX_REFUSAL_BYTES,
};

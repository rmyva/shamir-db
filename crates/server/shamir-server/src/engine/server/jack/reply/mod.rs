//! What the caller reads: the reply of the server in the named form, or a
//! refusal of this listener in the same form. And what ends without a reply.

mod held;
mod outcome;
mod refusal;

pub(in crate::engine::server::jack) use held::{Held, HeldKind};
pub(in crate::engine::server::jack) use outcome::{outcome_of_reply, Outcome};
pub(in crate::engine::server::jack) use refusal::{Refusal, MAX_REFUSAL_BYTES};

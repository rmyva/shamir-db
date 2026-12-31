//! The half of a program without a server: it writes a request by name out of
//! the builders and reads the named reply. The other half is what the server does
//! with both.

mod raise;
mod reply;
mod to_named;

pub use reply::{NamedRefusal, NamedReply, NamedReplyError, NamedResult};
pub use to_named::{to_named_request, Confirm};

#[cfg(test)]
pub(crate) use raise::{Raising, Spelling};

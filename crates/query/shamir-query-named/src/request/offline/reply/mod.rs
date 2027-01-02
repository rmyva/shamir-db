//! The named reply as the program reads it: results by alias, records with their
//! exact values, a refusal with what it left.

mod named_reply;
mod refusal;
mod result;
#[cfg(feature = "testsupport")]
mod rewrite;
mod value;

pub use named_reply::NamedReply;
pub use refusal::{NamedRefusal, NamedReplyError};
pub use result::NamedResult;

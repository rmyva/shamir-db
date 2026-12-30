//! The MessagePack of a reply, read with every check: a reply that is cut off,
//! has another type somewhere or declares a length it does not have is refused.

mod entries;
mod reader;

pub(super) use entries::{member, Entries, Seen};
pub(super) use reader::{Reader, Token};

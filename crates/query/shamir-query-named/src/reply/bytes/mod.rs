//! The MessagePack of a reply, read with every check: a reply that is cut off,
//! has another type somewhere or declares a length it does not have is refused.
//! The way back from a request reads the bytes of its own encoder with it.

mod entries;
mod reader;

pub(crate) use entries::{member, Entries, Seen};
pub(crate) use reader::{Reader, Token};

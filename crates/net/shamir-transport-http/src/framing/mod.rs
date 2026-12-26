//! HTTP/1.1 wire framing: request head parsing and body reading.

pub(crate) mod body;
pub(crate) mod head;
#[cfg(feature = "testsupport")]
pub mod testsupport;

pub(crate) use body::{read_body, BodyReadError};
pub(crate) use head::{read_head, HeadReadError};
pub use head::{HeadParseError, RequestHead};

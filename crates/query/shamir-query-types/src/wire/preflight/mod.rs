//! Pre-decode admission of wire bodies.

pub mod numeric_caps;
pub mod numeric_root;
pub mod raw_cursor;
pub mod reply;
pub use reply::encode as reply_encode;
pub mod request_decode;

pub use numeric_root::{check_numeric_root, RootRefusal};
pub use reply::encode::{encode_reply, ReplyEncodeError};
pub use reply::{decode_db_response, ReplyDecodeError};
pub use request_decode::{decode_db_request, RequestDecodeError};

#[cfg(test)]
mod tests;

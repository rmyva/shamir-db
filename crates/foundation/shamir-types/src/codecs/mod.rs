pub mod basic;
mod codec;
mod error;
pub mod interned;
#[cfg(test)]
pub mod tests;

pub use codec::Codec;
pub use error::CodecError;

// Re-export the MessagePack codec for convenience. The binary codec helpers
// are reached through their own modules (`basic::postcard`).
pub use basic::MessagePackCodec;

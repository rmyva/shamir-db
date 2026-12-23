//! Serialize any builder-produced wire DTO to the numeric msgpack wire.
//!
//! `build()` already yields the internal struct for the embedded path;
//! this module adds the network format via the [`ToWire`] extension trait.
//!
//! The blanket impl means any `T: Serialize` automatically gains
//! `.to_msgpack()`:
//!
//! ```rust
//! use shamir_query_builder::{Query, wire::ToWire};
//!
//! // Primary wire encoding — numeric (FieldId-keyed) msgpack:
//! let bytes = Query::from("users").build().to_msgpack().unwrap();
//! ```
//!
//! FK1: the former named `.to_query_value()` projection is removed; the
//! numeric wire codec is the only serialization surface.

mod error;
mod to_wire;

pub mod admin;
pub mod response;
pub mod schema_migration;

#[doc(inline)]
pub use admin::auth_key;
pub use error::WireError;
pub use to_wire::ToWire;

#[cfg(test)]
mod tests;

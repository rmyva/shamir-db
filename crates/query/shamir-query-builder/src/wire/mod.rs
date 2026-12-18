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
//! FK1: the former named `.to_query_value()` projection is removed from the
//! documented surface — named serialization refuses for the numeric-only
//! DTOs (ReadQuery, Select, InsertOp, BatchOp). It remains on the blanket
//! trait until the public API removal is decided (see the field-id wire
//! program report).

mod error;
mod to_wire;

pub mod admin;
pub mod response;
pub mod schema_migration;

/// Stable path: the former `token_admin` module was grouped under `admin`
/// (R4b step 1); the old public path keeps resolving through this re-export
/// of the unchanged submodule (it does not re-expose `list_activity`).
#[doc(inline)]
pub use admin::token_admin;

pub use error::WireError;
pub use to_wire::ToWire;

#[cfg(test)]
mod tests;

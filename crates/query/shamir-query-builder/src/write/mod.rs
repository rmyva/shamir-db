//! Write-operation builders: [`Doc`], [`Insert`], [`Update`], [`Upsert`],
//! [`Delete`].
//!
//! Each builder produces exactly the corresponding wire DTO from
//! `shamir_query_types::write` — no parallel model, no extra
//! serialization layer.
//!
//! # `Doc` — record-value builder
//!
//! A write record is a `QueryValue::Map` whose field values are **either**
//! literal `QueryValue`s **or** expressions (computed `{"$fn":...}`,
//! `{"$ref":...}`, `{"$query":...}`).  Expressions are produced by
//! encoding a [`FilterValue`] through a msgpack round-trip into `QueryValue`.
//!
//! ```ignore
//! use shamir_query_builder::{write::doc, val::*};
//!
//! let d = doc()
//!     .set("email", "Alice@X.COM").unwrap()
//!     .set("email_norm", func("strings/lower", [col("email")])).unwrap();
//! ```
//!
//! # Op builders
//!
//! ```ignore
//! use shamir_query_builder::write::*;
//! use shamir_query_builder::{val::*, filter::*};
//! use shamir_types::mpack;
//!
//! // Insert
//! let ins = insert("users")
//!     .row(doc().set("name", "Alice").unwrap())
//!     .build();
//!
//! // Update
//! let upd = update("users")
//!     .where_(eq("id", 1))
//!     .set(doc().set("name", "Bob").unwrap())
//!     .returning(UpdateReturnMode::All)
//!     .build();
//!
//! // Upsert (SetOp)
//! let ups = upsert("cache")
//!     .key(mpack!("k1"))
//!     .value(doc().set("v", 42).unwrap())
//!     .build();
//!
//! // Delete
//! let del = delete("sessions")
//!     .where_(eq("expired", true))
//!     .build();
//! ```

/// Client-side field dictionary scope (textual spelling -> FieldId).
///
/// Originally `src/dict.rs`; moved under `write/` for layout (folder limit).
pub mod dict;
pub mod field_dictionary;
pub use dict::*;
pub use field_dictionary::*;

mod builder_error;
pub(crate) mod finite;
mod ops;

pub use ops::{delete, doc, insert, update, upsert};

pub use builder_error::*;
pub use delete::*;
pub use doc::*;
pub use insert::*;
pub use update::*;
pub use upsert::*;

// Re-export `UpdateReturnMode` for ergonomic `use write::*` imports.
pub use shamir_query_types::write::UpdateReturnMode;

#[cfg(test)]
mod tests;

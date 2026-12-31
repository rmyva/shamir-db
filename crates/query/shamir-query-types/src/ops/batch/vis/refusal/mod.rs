//! What a refused request may have left on the server: the one rule of the Rust
//! client and of the named form (`shamir-query-named`). The TypeScript client
//! (`core/client/api/repeatable.ts`), which the Node package uses, and the Go
//! client have a copy of it; a test of `shamir-query-named` compares the lists
//! with those of TypeScript.
//!
//! "Nothing is left" needs a proof, "nobody knows" does not.

pub mod codes;
pub mod deed;

mod body;
mod effects;
mod outcome;

pub use body::{Body, Operation};
pub use deed::Deed;
pub use effects::Effects;
pub use outcome::Outcome;

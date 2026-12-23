//! Shared coverage-ledger module for the `shamir` language.
//!
//! Another crate's test can include it with
//! `#[path = "../../shamir-lang/tests/ledger/mod.rs"] mod ledger;` from
//! `crates/wasm/shamir-wasm-host/tests/` (path relative to the including
//! file), provided that crate depends on `shamir-query-types`.
//!
//! This file holds re-exports only; logic lives in the sibling modules.

pub mod classification;
pub mod variant_index;
pub mod variants;

pub use classification::{classify, Classification};
pub use variant_index::{variant_index, VARIANT_COUNT};
pub use variants::{all_variants, variant_name};

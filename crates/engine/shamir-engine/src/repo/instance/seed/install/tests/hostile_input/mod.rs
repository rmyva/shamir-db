//! Hostile-input tests for the seed install surfaces: `translate_row`,
//! `SeedReceipt`/`SeedInstallState` metadata loads, `SeedTable` inventory
//! loads and the `SeedImageWriter` refusals. No panic, no hang, bounded
//! allocation, typed refusal. All seeds come from the crate's own encoders.

mod harness;
mod metadata_tests;
mod row_tests;
mod writer_tests;

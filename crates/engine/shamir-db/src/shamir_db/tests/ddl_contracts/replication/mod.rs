//! Server-side replication DDL contract tests, split by topic from the former
//! `replication_ddl_tests.rs` (layout cap). Manifest only — no test code.

pub mod helpers;

mod binding_recreation_tests;
mod drop_detach_tests;
mod durability_predicate_tests;
mod publication_subscription_tests;
mod resync_quarantine_tests;

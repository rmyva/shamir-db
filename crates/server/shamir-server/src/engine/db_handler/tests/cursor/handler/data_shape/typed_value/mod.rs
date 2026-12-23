//! Typed-value ORDER BY fallback tests, split by topic:
//! promoted values (Dec/Big/Bin/List), previously-safe keyset regressions,
//! and the schema-typed-scalar gate.

pub mod keyset_regression_tests;
pub mod promoted_value_tests;
pub mod schema_gate_tests;

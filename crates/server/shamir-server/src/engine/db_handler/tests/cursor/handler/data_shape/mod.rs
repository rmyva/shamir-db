//! Null/data-shape behavior of the wire cursor handler: NULL ordering with
//! mode flags, schema null probes, and typed-value fallbacks.
//! Declarations/re-exports only; fixtures live in `super::common`.

pub mod null_order_mode_tests;
pub mod schema_null_probe_tests;
pub mod typed_value;

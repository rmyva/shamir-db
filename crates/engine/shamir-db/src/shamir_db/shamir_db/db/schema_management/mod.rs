//! Declarative schema storage + interning — Phase A2 (module manifest).

mod rule_fit;
mod schema_ops;
mod schema_rules;
mod schema_table_create;
mod stored_literals;

#[cfg(test)]
mod tests;

pub(crate) use rule_fit::rule_fault;
pub use schema_rules::*;

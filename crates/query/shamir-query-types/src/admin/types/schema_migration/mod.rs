//! Typed application-schema migration models, protocol DTOs, and canonical body.

#[cfg(feature = "crypto")]
pub mod canonical;
pub mod model;
pub mod protocol;

#[cfg(feature = "crypto")]
pub use canonical::{
    canonical_body, canonical_body_checksum, canonical_body_checksum_before_field_ids,
    canonical_body_checksum_with, canonical_body_with, has_constraints_without_current_form,
    journaled_body_checksum_with, MigrationDictionaries, PinnedFieldDictionary,
    SchemaMigrationCanonicalError,
};
pub use model::{
    validate_migration_set, validate_query_value, validate_query_values, validate_schema_rules,
    SchemaMigrationBody, SchemaMigrationError, SchemaMigrationFunctionDependencies,
    SchemaMigrationMetadata, SchemaMigrationOp,
};
pub use protocol::*;

#[cfg(test)]
mod tests;

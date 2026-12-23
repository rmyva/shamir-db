use crate::query::batch::BatchError;
use crate::shamir_db::execute::admin_db_schema_migration::{
    schema_migration_lifecycle_code, schema_migration_lifecycle_refusal_message,
    SchemaMigrationLifecycleGuard,
};
use crate::shamir_db::system_store::DatabaseIdentity;
use crate::DbError;

pub(in crate::shamir_db) type DatabaseLifecycleReservation<'a> =
    Option<(DatabaseIdentity, SchemaMigrationLifecycleGuard<'a>)>;

pub(in crate::shamir_db) enum DatabaseLifecycleError {
    MigrationFence,
    Database(DbError),
}

impl From<DbError> for DatabaseLifecycleError {
    fn from(error: DbError) -> Self {
        Self::Database(error)
    }
}

impl DatabaseLifecycleError {
    pub(in crate::shamir_db) fn into_batch_error(
        self,
        op: &str,
        name: &str,
        map_db_error: fn(DbError) -> BatchError,
    ) -> BatchError {
        match self {
            Self::MigrationFence => BatchError::query_coded(
                "",
                schema_migration_lifecycle_code(),
                schema_migration_lifecycle_refusal_message(op, name),
            ),
            Self::Database(error) => map_db_error(error),
        }
    }

    pub(super) fn into_db_error(self, op: &str, name: &str) -> DbError {
        match self {
            Self::MigrationFence => {
                DbError::Validation(schema_migration_lifecycle_refusal_message(op, name))
            }
            Self::Database(error) => error,
        }
    }
}

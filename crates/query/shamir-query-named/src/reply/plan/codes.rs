//! What the code of a refusal proves. A write that is no transaction left
//! nothing only by a code of these lists, which the server gives before the
//! first change; each group names the place that shows it, under `crates/`.
//! Every other code, one of a newer server too, leaves the outcome unknown.
//!
//! `execute/` stands for `engine/shamir-db/src/shamir_db/execute/`, `db/` for
//! `engine/shamir-db/src/shamir_db/shamir_db/db/` and `db_handler/` for
//! `server/shamir-server/src/engine/db_handler/`.
//!
//! These operations have more than one step and can stop half way. Their other
//! codes, `internal` and `invalid_request` above all, do not tell where.
//!
//! | Operation | What can be left | Place |
//! |---|---|---|
//! | `create_scram_user`, `create_user` | the user without its `roles` | `db_handler/handlers/admin.rs`, `server/shamir-sync/src/sync/ports.rs` |
//! | `create_repo` | the repository with some of its `tables` | `db/db_management/repository.rs` |
//! | `rename_db`, `rename_repo` | rows of the catalogue under both names | `db/db_management/{database,repository}.rs` |
//! | `drop_db`, `drop_repo` | some of the tables and repositories are gone | `execute/admin_db/admin_db_repo.rs` |
//! | `alter_repo`, `set_retention` | a setting that is stored and not in force | `execute/repo_admin/admin_repo_durability.rs`, `engine/shamir-engine-table/src/support/model/settings/retention_config.rs` |
//! | `create_table` | the row of a table that is not open | `db/table_management.rs` |
//! | `drop_table` | the table without its indexes or validators | `execute/admin_ddl/admin_table_index.rs`, `db/table_management.rs` |
//! | `rename_table` | a rename that ends when the repository is opened again | `db/table_management.rs` |
//! | `create_index`, `drop_index` | an index that is half built or half removed | `engine/shamir-engine-table/src/table_manager/admission/`, `execute/admin_ddl/admin_index_ops.rs` |
//! | `rename_index` | both indexes | `engine/shamir-engine-table/src/table_manager/admission/domain/barrier/write_domain_rename_admitted.rs` |
//! | `set_table_schema`, `add_schema_rule`, `remove_schema_rule` | stored rules that are not in force | `execute/admin_ddl/admin_schema.rs` |
//! | `create_function`, `alter_function`, `rename_function`, `drop_function` | a stored function that is not the one that runs, or two names | `db/function/` |
//! | `create_validator`, `rename_validator`, `drop_validator` | the same for a validator | `db/validator/` |
//! | `bind_validator`, `unbind_validator` | a binding in doubt until the server starts again | `engine/shamir-engine-table/src/table_manager/accessors/table_manager_validators.rs` |
//! | `create_function_folder`, `rename_function_folder` | some of the folders | `db/function/management.rs` |
//! | `create_subscription`, `alter_subscription`, `drop_subscription` | an unfinished, stopped or released subscription | `execute/admin_db/admin_replication.rs`, `engine/shamir-db/src/repl_binding/pending.rs` |
//! | `create_publication`, `drop_publication`, `create_replication_profile`, `drop_replication_profile` | the change itself, when only its flush failed | `execute/admin_db/admin_replication.rs` |
//! | `purge_history` | some of the history is gone | `execute/admin_db/admin_retention.rs` |
//! | `interner_touch` | the names before the refused one | `execute/admin_meta/admin_interner.rs` |
//! | `application_schema` | the operations before the refused one; the same migration goes on from there | `execute/admin_db/schema_migration/apply/` |

use shamir_query_types::wire::WireFaultCode as Code;

pub(super) const MIGRATION: &str = "application_schema";

/// Before the first operation of a batch: the version, the wait, the node that
/// only reads and the declared dictionaries (`db_handler/repo_admin/execute.rs`,
/// `execute_unlogged`; `db_handler/repo_admin/native_handler.rs`, `tx_batch_form`,
/// `operation_form` and `follower_refusal`;
/// `execute/core/scope_pin/pinned_repos.rs`, `bind`).
pub(super) const BEFORE: &[Code] = &[
    Code::UnsupportedQueryVersion,
    Code::DictionaryMismatch,
    Code::ReadOnlyReplica,
    Code::OnlineBackupFollowerReadOnly,
    Code::VisibilityWaitInvalid,
];

/// The same for rights and tags (`db_handler/handlers/admin.rs`, `refused_admin_op`
/// and `check_destructive_hmacs`; in a transaction
/// `db_handler/repo_admin/native_handler.rs`, `tx_batch_form`), unless the batch
/// holds a schema migration, which asks for them itself
/// (`execute/admin_db/schema_migration/function_family/admission.rs`).
pub(super) const BEFORE_WITHOUT_MIGRATION: &[Code] = &[
    Code::PermissionDenied,
    Code::HmacRequired,
    Code::HmacMismatch,
];

/// Before the first operation of a `tx_execute`: its transaction is another
/// one, is over or can only be rolled back
/// (`db_handler/repo_admin/tx_handlers.rs`, `tx_execute_inner`;
/// `engine/shamir-engine/src/query/batch/exec/interactive_tx.rs`).
pub(super) const BEFORE_IN_TRANSACTION: &[Code] = &[
    Code::TxNotFound,
    Code::TxExpired,
    Code::TxWrongDb,
    Code::TxWrongRepo,
    Code::TxRollbackOnly,
];

/// Before the commit, about the transaction that is open
/// (`db_handler/repo_admin/tx_handlers.rs`, `tx_commit_with_options`; the version
/// in `db_handler/handler/core.rs`). Not here: `tx_not_found`, because a commit
/// whose reply was lost has ended the transaction too, and `access_denied` and
/// `tx_wrong_db`, because its number may be that of another transaction since
/// then: each repository counts its own.
pub(super) const BEFORE_COMMIT: &[Code] = &[
    Code::UnsupportedQueryVersion,
    Code::VisibilityWaitInvalid,
    Code::ReadOnlyReplica,
    Code::TxRollbackOnly,
];

/// Codes that stand before the first change of the operations and requests `of`.
struct Guard {
    of: &'static [&'static str],
    codes: &'static [Code],
}

/// Before every operation but a migration, which gives them between its steps:
/// a right, a database, a migration that runs or is in doubt
/// (`execute/repo_admin/db_execute.rs`, `execute/core/admin_dispatch.rs`,
/// `execute/admin_db/schema_migration/fence.rs`), a repository that is another one by now
/// (`pinned_repos.rs`, `require_live`), and the queues of the server
/// (`db_handler/handlers/admin.rs`, `server/shamir-sync/src/sync/ports.rs`).
const EVERY: &[Code] = &[
    Code::AccessDenied,
    Code::UnknownDb,
    Code::SchemaMigrationInProgress,
    Code::SchemaMigrationInDoubt,
    Code::RepositoryReplaced,
    Code::ServerBusy,
];

const GUARDS: &[Guard] = &[
    // The name is taken: `execute/admin_db/admin_db_repo.rs`,
    // `execute/admin_ddl/admin_table_index.rs`, `execute/admin_db/admin_replication.rs`.
    Guard {
        of: &[
            "create_db",
            "create_repo",
            "create_table",
            "create_index",
            "create_subscription",
        ],
        codes: &[Code::AlreadyExists],
    },
    // There is no such thing: `execute/admin_ddl/admin_users_roles.rs`,
    // `admin_schema.rs`, `admin_index_ops.rs`, `execute/admin_db/admin_replication.rs`,
    // `admin_retention.rs`, `db_handler/handlers/admin.rs`,
    // `db_handler/handlers/guards/auth_keys.rs`.
    Guard {
        of: &[
            "drop_user",
            "grant_role",
            "revoke_role",
            "set_table_schema",
            "add_schema_rule",
            "remove_schema_rule",
            "drop_index",
            "alter_subscription",
            "cancel_journal_hold",
            "set_superuser",
            "set_replicator",
            "add_auth_key",
            "revoke_auth_key",
        ],
        codes: &[Code::NotFound],
    },
    // `admin_db_repo.rs`, `admin_retention.rs`.
    Guard {
        of: &["rename_repo", "cancel_journal_hold"],
        codes: &[Code::UnknownRepo],
    },
    // It is in use: `admin_db_repo.rs`, `admin_table_index.rs`,
    // `execute/admin_meta/admin_function.rs`.
    Guard {
        of: &["drop_db", "drop_repo", "drop_table", "drop_function"],
        codes: &[Code::StillReferenced],
    },
    // A `path` is given: `admin_db_repo.rs`.
    Guard {
        of: &["create_repo"],
        codes: &[Code::UnsupportedOperation],
    },
    // The user still owns something: `admin_users_roles.rs`.
    Guard {
        of: &["drop_user"],
        codes: &[Code::Validation],
    },
    // A backup runs: `hold_off_backup` in `admin_index_ops.rs`,
    // `admin_table_index.rs` and `admin_schema.rs`.
    Guard {
        of: &[
            "create_index",
            "drop_index",
            "rename_index",
            "drop_table",
            "set_table_schema",
            "add_schema_rule",
            "remove_schema_rule",
        ],
        codes: &[Code::TxConflict],
    },
    // The table follows a leader or is being renamed. What fails later in these
    // two has no code: `admin_table_index.rs`.
    Guard {
        of: &["create_index", "drop_table"],
        codes: &[Code::ReplicationDestinationBound],
    },
    Guard {
        of: &["drop_table"],
        codes: &[Code::TableRenameInProgress],
    },
    // `admin_index_ops.rs`.
    Guard {
        of: &["drop_index", "rename_index"],
        codes: &[Code::CrossFamilyCollision],
    },
    // The rules are read before they are stored: `admin_schema.rs`.
    Guard {
        of: &["set_table_schema", "add_schema_rule", "remove_schema_rule"],
        codes: &[
            Code::Validation,
            Code::VersionConflict,
            Code::UnsupportedOperation,
            Code::FkRequiresIndex,
            Code::UniqueRequiresIndex,
        ],
    },
    // `execute/admin_ddl/schema/create_table_schema.rs`.
    Guard {
        of: &["create_table"],
        codes: &[
            Code::UnsupportedOperation,
            Code::FkRequiresIndex,
            Code::UniqueRequiresIndex,
        ],
    },
    // `execute/admin_meta/admin_access.rs`, `db_handler/handlers/admin.rs`.
    Guard {
        of: &["chown", "chgrp", "add_group_member", "set_superuser"],
        codes: &[Code::InvalidOwner],
    },
    // `execute/admin_meta/admin_buffer.rs`.
    Guard {
        of: &["set_buffer_config", "alter_buffer_config"],
        codes: &[Code::BufferConfigNoEffect],
    },
    // `admin_replication.rs`.
    Guard {
        of: &["alter_subscription"],
        codes: &[Code::PendingCreationBarrier],
    },
    // The server has no user directory: `admin_users_roles.rs`,
    // `db_handler/handlers/admin.rs`, `auth_keys.rs`.
    Guard {
        of: &[
            "create_user",
            "drop_user",
            "grant_role",
            "revoke_role",
            "create_scram_user",
            "set_superuser",
            "set_replicator",
            "change_password_verify",
            "add_auth_key",
            "revoke_auth_key",
        ],
        codes: &[Code::UnsupportedOperation],
    },
    // `db_handler/handlers/admin.rs`.
    Guard {
        of: &["create_scram_user"],
        codes: &[Code::UserExists, Code::InvalidUsername],
    },
    // The form, the challenge and the rules of the directory, under its write
    // lock: `db_handler/handlers/admin.rs`, `auth_keys.rs`,
    // `server/shamir-server-security/src/security/user_directory/directory/key_admin.rs`.
    Guard {
        of: &["change_password_verify", "add_auth_key", "revoke_auth_key"],
        codes: &[Code::Validation],
    },
    Guard {
        of: &["add_auth_key"],
        codes: &[Code::ConflictingBinding],
    },
    // No run is registered; at most the empty folder of the destination is there:
    // `server/shamir-server/src/boot/config/diagnostics/backup_online/registry/core.rs`.
    Guard {
        of: &["start_backup"],
        codes: &[
            Code::BackupInvalidDestination,
            Code::BackupUnavailable,
            Code::BackupAlreadyRunning,
        ],
    },
    // `db_handler/repo_admin/support/export_gate.rs`,
    // `server/shamir-server/src/boot/config/diagnostics/logical/export_online/service.rs`.
    Guard {
        of: &["start_export"],
        codes: &[
            Code::Validation,
            Code::UnsupportedOperation,
            Code::OnlineExportAlreadyRunning,
            Code::OnlineExportUnavailable,
            Code::OnlineExportScopeUnavailable,
            Code::ServerShuttingDown,
        ],
    },
    Guard {
        of: &["cancel_export"],
        codes: &[Code::UnsupportedOperation, Code::OnlineExportNotFound],
    },
    // Before the fence: `execute/admin_db/schema_migration/apply/apply.rs`
    // (`authorize_superuser_operations`, `refuse_hmac_gated` and the checks of the
    // journal) or the gate of the server (`db_handler/repo_admin/execute.rs`;
    // `db_handler/repo_admin/native_handler.rs`, `follower_refusal`). A step of the
    // run that is refused gives none of these codes (`effects/refusal.rs` beside
    // it).
    Guard {
        of: &[MIGRATION],
        codes: &[
            Code::PermissionDenied,
            Code::HmacRequired,
            Code::HmacMismatch,
            Code::SchemaMigrationFollowerReadOnly,
            Code::SchemaMigrationIdentityMismatch,
            Code::SchemaMigrationPredecessorMismatch,
            Code::SchemaMigrationChecksumMismatch,
        ],
    },
];

/// Whether the operation or request `op`, alone in its batch, gives `code`
/// only before its first change.
pub(super) fn precedes(op: &str, code: Code) -> bool {
    (op != MIGRATION && EVERY.contains(&code))
        || GUARDS
            .iter()
            .any(|guard| guard.of.contains(&op) && guard.codes.contains(&code))
}

/// Given when the server itself cannot tell what became of a write. A
/// transaction is judged by this list and the next two: its other codes come
/// before the commit. Not here is `timeout`: the deadline is asked before a
/// commit and never after it
/// (`engine/shamir-engine/src/query/batch/exec/batch_execute/transactional.rs`,
/// `engine/shamir-engine/src/query/batch/control/receipts/propagation.rs`).
pub(super) const IN_DOUBT: &[Code] = &[
    Code::WalOutcomeUnknown,
    Code::WalDurability,
    // What a commit without a known end is answered with
    // (`db_handler/repo_admin/execute.rs`, `engine_error_reply`).
    Code::WalRequiresReopen,
    Code::Internal,
    Code::SchemaMigrationPostconditionFailed,
];

/// Also given after the operations ran.
pub(super) const AFTER: &[Code] = &[Code::ResultTooLarge, Code::Cancelled, Code::WalDurability];

/// Also given when the operations are committed and the subscriptions beside
/// them do not start (`db_handler/repo_admin/execute.rs`;
/// `db_handler/handlers/subscribe_handler.rs`, `finalize_reply`).
pub(super) const ACTIVATION: &[Code] = &[Code::UnknownTable, Code::ServerBusy];

/// The same request can succeed later, and nothing else has to be done for it.
pub(super) const RETRYABLE: &[Code] = &[
    Code::LockTimeout,
    Code::TxConflict,
    Code::WalRetentionExceeded,
    Code::ServerBusy,
    Code::OnlineExportScopeUnavailable,
    Code::IndexDrainInProgress,
    Code::SchemaMigrationInProgress,
    Code::TxHandleConflict,
    Code::CursorIdConflict,
    Code::TableRenameInProgress,
];

/// Whether a request that was refused with `code` before it ran can succeed
/// later, with nothing else done for it.
pub fn passes_later(code: Code) -> bool {
    RETRYABLE.contains(&code)
}

/// The operations and requests of [`GUARDS`], for the test that looks for them
/// in the tables.
#[cfg(test)]
pub(crate) fn guarded() -> impl Iterator<Item = &'static str> {
    GUARDS.iter().flat_map(|guard| guard.of).copied()
}

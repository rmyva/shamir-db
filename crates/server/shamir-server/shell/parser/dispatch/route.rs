//! The routing of one parsed command: the auth-kind gate, then the family.

use super::local::{catalogue, connect_outcome, ping_outcome, profile_outcome};
use super::operate::{
    activity_outcome, jobs_outcome, maintenance_outcome, rest_outcome, state_outcome,
};
use super::plan::plan_outcome;
use super::security::{access_outcome, keys_outcome, password_outcome, session_outcome};
use crate::shell::commands::data::{DataCli, TxCli};
use crate::shell::commands::manage::{
    plan_changes, plan_migration, plan_wait, DbCli, FunctionCli, GroupCli, IndexCli, MigrationStep,
    ReplicationCli, RepoCli, TableCli, UserCli,
};
use crate::shell::commands::{
    AccessCommand, ActivityCommand, Catalogue, JobsCommand, KeyCommand, MaintenanceCommand,
    PasswordChange, RestCommand, SessionCommand, StateCommand,
};
use crate::shell::parser::grammar::{
    command_id, ActivityCli, BackupCli, Command, DiagCli, ExportCli, ImportCli, KeyCli, Mode,
    OnlineExportCli, Outcome, PasswordCli, RestCli, RightsCommand, ScheduleCli, SchemaMigrationCli,
    ShellArgs, VersionCommand,
};
use crate::shell::parser::session::{Ctx, Session};

/// Dispatches one parsed command; batch callers pass a fresh `None` session.
pub(in crate::shell::parser) fn dispatch(
    shell: &ShellArgs,
    mode: Mode,
    command: Command,
    session: &mut Option<Session>,
    runtime: &tokio::runtime::Runtime,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    let id = command_id(&command);
    let auth = session.as_ref().map_or(shell.auth, |state| state.auth);
    if let (false, None, Err(err)) = (
        matches!(command, Command::Connect { .. }),
        session.as_ref(),
        auth.check(),
    ) {
        return (id, None, Err(err));
    }
    let interactive = mode == Mode::Interactive;
    // Views answer here; changes and document commands yield a plan.
    let planned = match command {
        Command::Connect { name, auth } => {
            return connect_outcome(shell, mode, session, runtime, ctx, (name, auth))
        }
        Command::Ping => return ping_outcome(shell, mode, session, runtime, ctx),
        Command::Profile { action } => return profile_outcome(shell, action, ctx),
        Command::Db { action } => match action {
            DbCli::List => {
                return catalogue(shell, mode, session, runtime, ctx, Catalogue::Databases)
            }
            action => action.plan(),
        },
        Command::Repo { action } => {
            let which = match action {
                RepoCli::List => Catalogue::Repos,
                RepoCli::Describe { repo } => Catalogue::DescribeRepo { repo },
                action => {
                    let planned = action.plan();
                    return plan_outcome(shell, mode, session, runtime, ctx, id, planned);
                }
            };
            return catalogue(shell, mode, session, runtime, ctx, which);
        }
        Command::Table { action } => {
            let which = match action {
                TableCli::List { repo } => Catalogue::Tables { repo },
                TableCli::Describe { repo, table } => Catalogue::Describe { repo, table },
                TableCli::Schema { repo, table } => Catalogue::Schema { repo, table },
                action => {
                    let planned = action.plan();
                    return plan_outcome(shell, mode, session, runtime, ctx, id, planned);
                }
            };
            return catalogue(shell, mode, session, runtime, ctx, which);
        }
        Command::Index { action } => match action {
            IndexCli::List { repo, table } => {
                let which = Catalogue::Indexes { repo, table };
                return catalogue(shell, mode, session, runtime, ctx, which);
            }
            action => action.plan(),
        },
        Command::Schema { action } => action.plan(),
        Command::Function { action } => match action {
            FunctionCli::List { folder } => {
                let which = Catalogue::Functions { folder };
                return catalogue(shell, mode, session, runtime, ctx, which);
            }
            action => action.plan(),
        },
        Command::Validator { action } => action.plan(),
        Command::Status => {
            return state_outcome(shell, mode, session, runtime, ctx, id, StateCommand::Status)
        }
        Command::Version { action } => match action {
            VersionCommand::Show => {
                let view = StateCommand::VersionShow;
                return state_outcome(shell, mode, session, runtime, ctx, id, view);
            }
            VersionCommand::Stamp => {
                let which = MaintenanceCommand::VersionStamp;
                return maintenance_outcome(shell, mode, session, runtime, ctx, id, which);
            }
            VersionCommand::Migrate => {
                let which = MaintenanceCommand::VersionMigrate;
                return maintenance_outcome(shell, mode, session, runtime, ctx, id, which);
            }
        },
        Command::Replication { action } => match action {
            ReplicationCli::Subscriptions => {
                let view = StateCommand::ReplicationSubscriptions;
                return state_outcome(shell, mode, session, runtime, ctx, id, view);
            }
            action => action.plan(),
        },
        Command::Data { action } => {
            let view = match action {
                DataCli::Count {
                    database,
                    repo,
                    table,
                } => StateCommand::Count {
                    db: database,
                    repo,
                    table,
                },
                DataCli::Head {
                    database,
                    repo,
                    table,
                    rows,
                } => StateCommand::Head {
                    db: database,
                    repo,
                    table,
                    rows,
                },
                DataCli::Get {
                    database,
                    repo,
                    table,
                    key,
                    scope,
                } => StateCommand::Get {
                    db: database,
                    repo,
                    table,
                    key,
                    scope,
                },
                action => {
                    let planned = action.plan(interactive);
                    return plan_outcome(shell, mode, session, runtime, ctx, id, planned);
                }
            };
            return state_outcome(shell, mode, session, runtime, ctx, id, view);
        }
        Command::Tx { action } => Ok(TxCli::plan(action)),
        Command::Changes {
            repo,
            from,
            limit,
            incarnations,
        } => Ok(plan_changes(repo, from, limit, incarnations)),
        Command::Wait {
            repo,
            version,
            timeout_ms,
        } => plan_wait(repo, version, timeout_ms),
        Command::User { action } => match action {
            UserCli::List => {
                let view = AccessCommand::Users;
                return access_outcome(shell, mode, session, runtime, ctx, view, None);
            }
            action => action.plan(),
        },
        Command::Group { action } => {
            let view = match action {
                GroupCli::Tree { db } => AccessCommand::GroupTree { db },
                GroupCli::Members => AccessCommand::GroupMembers,
                action => {
                    let planned = action.plan();
                    return plan_outcome(shell, mode, session, runtime, ctx, id, planned);
                }
            };
            return access_outcome(shell, mode, session, runtime, ctx, view, None);
        }
        Command::Role { action } => action.plan(),
        Command::Rights {
            action: RightsCommand::Show { path },
        } => {
            let view = AccessCommand::RightsShow { path };
            return access_outcome(shell, mode, session, runtime, ctx, view, None);
        }
        Command::Chmod {
            path,
            mode: file_mode,
            yes,
        } => {
            let change = AccessCommand::Chmod {
                path,
                mode: file_mode,
            };
            return access_outcome(shell, mode, session, runtime, ctx, change, Some(yes));
        }
        Command::Chown { path, owner, yes } => {
            let change = AccessCommand::Chown { path, owner };
            return access_outcome(shell, mode, session, runtime, ctx, change, Some(yes));
        }
        Command::Chgrp { path, group, yes } => {
            let change = AccessCommand::Chgrp { path, group };
            return access_outcome(shell, mode, session, runtime, ctx, change, Some(yes));
        }
        Command::Rest { action } => {
            let action = match action {
                RestCli::Ping { authority } => RestCommand::Ping { authority },
                RestCli::Count {
                    database,
                    repo,
                    table,
                    authority,
                } => RestCommand::Count {
                    authority,
                    db: database,
                    repo,
                    table,
                },
            };
            return rest_outcome(shell, mode, session, runtime, ctx, action);
        }
        Command::Key { action } => {
            let action = match action {
                KeyCli::List { user } => KeyCommand::List { user },
                KeyCli::Enroll {
                    user,
                    label,
                    key_file,
                    yes,
                } => KeyCommand::Enroll {
                    user,
                    label,
                    key_file,
                    yes,
                },
                KeyCli::Revoke { kid, user, yes } => KeyCommand::Revoke { kid, user, yes },
            };
            return keys_outcome(shell, mode, session, runtime, ctx, action);
        }
        Command::Password {
            action: PasswordCli::Change { active_keys, yes },
        } => {
            let action = PasswordChange { active_keys, yes };
            return password_outcome(shell, mode, session, runtime, ctx, action);
        }
        Command::Logout { others, yes } => {
            let action = SessionCommand::Logout { others, yes };
            return session_outcome(shell, mode, session, runtime, ctx, action);
        }
        Command::Kick {
            user,
            session: handle,
            yes,
        } => {
            let action = SessionCommand::Kick {
                user,
                session: handle,
                yes,
            };
            return session_outcome(shell, mode, session, runtime, ctx, action);
        }
        Command::Activity { action } => {
            let action = match action {
                ActivityCli::Sessions { all, limit } => ActivityCommand::Sessions { all, limit },
                ActivityCli::Requests { all, limit } => ActivityCommand::Requests { all, limit },
                ActivityCli::Cancel { request, yes } => ActivityCommand::Cancel { request, yes },
                ActivityCli::Transactions { all, limit } => {
                    ActivityCommand::Transactions { all, limit }
                }
                ActivityCli::Cursors { all, limit } => ActivityCommand::Cursors { all, limit },
                ActivityCli::CancelTx { handle, yes } => ActivityCommand::CancelTx { handle, yes },
                ActivityCli::CancelCursor { cursor, yes } => {
                    ActivityCommand::CancelCursor { cursor, yes }
                }
            };
            return activity_outcome(shell, mode, session, runtime, ctx, action);
        }
        Command::Log(action) => action.plan(),
        Command::Audit(action) => action.plan(),
        Command::Metrics(action) => action.plan(),
        Command::Shapes { action } => action.plan(),
        Command::Holds { action } => action.plan(),
        Command::Ddl { action } => action.plan(),
        Command::Backup { action } => {
            let which = match action {
                BackupCli::Start { to, yes } => MaintenanceCommand::BackupStart { to, yes },
                BackupCli::Status => MaintenanceCommand::BackupStatus,
                BackupCli::Cancel { yes } => MaintenanceCommand::BackupCancel { yes },
                BackupCli::Verify { snapshot } => MaintenanceCommand::BackupVerify { snapshot },
                BackupCli::Restore => MaintenanceCommand::BackupRestore,
                BackupCli::Snapshot => MaintenanceCommand::BackupSnapshot,
                BackupCli::Schedule {
                    action: ScheduleCli::Show,
                } => {
                    let which = JobsCommand::ScheduleShow;
                    return jobs_outcome(shell, mode, session, runtime, ctx, which);
                }
            };
            return maintenance_outcome(shell, mode, session, runtime, ctx, id, which);
        }
        Command::SchemaMigration { action } => {
            let (step, database_id, file, yes) = match action {
                SchemaMigrationCli::Status {
                    database_id,
                    file: None,
                } => {
                    let which = MaintenanceCommand::SchemaMigrationStatus { database_id };
                    return maintenance_outcome(shell, mode, session, runtime, ctx, id, which);
                }
                SchemaMigrationCli::Status { database_id, file } => {
                    (MigrationStep::Status, database_id, file, false)
                }
                SchemaMigrationCli::Plan { database_id, file } => {
                    (MigrationStep::Plan, database_id, file, false)
                }
                SchemaMigrationCli::Apply {
                    database_id,
                    file,
                    yes,
                } => (MigrationStep::Apply, database_id, file, yes),
            };
            plan_migration(step, &database_id, file, yes, interactive)
        }
        Command::Export { action } => match action {
            ExportCli::Logical => {
                let which = MaintenanceCommand::ExportLogical;
                return maintenance_outcome(shell, mode, session, runtime, ctx, id, which);
            }
            ExportCli::Online { action } => {
                let jobs = match action {
                    OnlineExportCli::Start {
                        database,
                        repo,
                        table,
                        schema_only,
                        include_artifacts,
                        yes,
                    } => JobsCommand::ExportStart {
                        database,
                        repo,
                        table,
                        schema_only,
                        include_artifacts,
                        yes,
                    },
                    OnlineExportCli::Status => JobsCommand::ExportStatus,
                    OnlineExportCli::Cancel { yes } => JobsCommand::ExportCancel { yes },
                };
                return jobs_outcome(shell, mode, session, runtime, ctx, jobs);
            }
        },
        Command::Import {
            action: ImportCli::Logical,
        } => {
            let which = MaintenanceCommand::ImportLogical;
            return maintenance_outcome(shell, mode, session, runtime, ctx, id, which);
        }
        Command::Diag { action } => {
            let which = match action {
                DiagCli::Integrity => MaintenanceCommand::DiagIntegrity,
                DiagCli::Wal => MaintenanceCommand::DiagWal,
                DiagCli::Durability { repo } => MaintenanceCommand::DiagDurability { repo },
            };
            return maintenance_outcome(shell, mode, session, runtime, ctx, id, which);
        }
    };
    plan_outcome(shell, mode, session, runtime, ctx, id, planned)
}

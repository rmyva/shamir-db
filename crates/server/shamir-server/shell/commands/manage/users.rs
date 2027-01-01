//! Accounts, roles and groups.

use serde_json::{json, Value};
use shamir_query_builder::ddl;
use shamir_query_types::admin::GroupRef;
use shamir_query_types::read::receipts::UserDirectoryEntry;
use shamir_server::bootstrap::account_name;
use zeroize::Zeroizing;

use super::plan::{routing, send, Guard, Plan, Refusal, Reply, Work};
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// Longest accepted account, role or group name, in bytes.
const MAX_NAME_BYTES: usize = 255;

#[cfg(test)]
#[path = "../../tests/commands/access/manage_user_drop_tests.rs"]
mod user_drop_tests;

/// The state of an account flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(in crate::shell) enum Switch {
    On,
    Off,
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum UserCli {
    /// List the principal directory rows.
    List,
    /// Create a login account; the password comes from the prompt or from
    /// standard input.
    Create {
        name: String,
        #[arg(long = "role", value_name = "ROLE")]
        roles: Vec<String>,
        /// Scope the account to one database.
        #[arg(long, value_name = "DB")]
        database: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    Drop {
        name: String,
        #[arg(long)]
        if_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    Superuser {
        name: String,
        #[arg(value_enum)]
        state: Switch,
        #[arg(long)]
        yes: bool,
    },
    Replicator {
        name: String,
        #[arg(value_enum)]
        state: Switch,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum GroupCli {
    /// Show the access tree, optionally restricted to one database.
    Tree {
        #[arg(long)]
        db: Option<String>,
    },
    /// Show the groups with their members.
    Members,
    Create {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    Drop {
        name: String,
        #[arg(long)]
        if_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    Rename {
        name: String,
        to: String,
        #[arg(long)]
        yes: bool,
    },
    Add {
        name: String,
        user: String,
        #[arg(long)]
        yes: bool,
    },
    Remove {
        name: String,
        user: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum RoleCli {
    Grant {
        role: String,
        user: String,
        #[arg(long)]
        yes: bool,
    },
    Revoke {
        role: String,
        user: String,
        #[arg(long)]
        yes: bool,
    },
}

/// Account work that is not one ready batch operation.
pub(in crate::shell) enum UserWork {
    Create {
        name: String,
        roles: Vec<String>,
        database: Option<String>,
        /// Read after the login.
        password: Option<Zeroizing<Vec<u8>>>,
    },
    Superuser {
        name: String,
        on: bool,
    },
    Replicator {
        name: String,
        on: bool,
    },
    Member {
        group: String,
        user: String,
        add: bool,
    },
}

/// Resolve the exact or login-form spelling to the account directory entry.
fn stored_user_name(users: &[UserDirectoryEntry], requested: &str) -> Option<String> {
    let exact = users.iter().find(|user| user.name == requested);
    let login_form = account_name(requested)
        .ok()
        .and_then(|normalized| users.iter().find(|user| user.name == normalized));
    exact.or(login_form).map(|user| user.name.clone())
}

/// Reads stored spelling before the interactive confirmation. `None` is an
/// ordinary absent target, retained for `--if-exists` handling.
pub(in crate::shell) async fn resolve_drop(
    client: &SessionClient,
    db: &str,
    requested: &str,
) -> Result<Option<String>, ShellError> {
    let users = client.sdk().list_users(db).await.map_err(request_error)?;
    Ok(stored_user_name(&users, requested))
}

fn valid(names: &[&str]) -> Result<(), ShellError> {
    let bad = |name: &&str| {
        name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control)
    };
    if names.iter().any(bad) {
        return Err(ShellError::Usage);
    }
    Ok(())
}

fn account(
    id: &'static str,
    op: &'static str,
    guard: Guard,
    needs_db: bool,
    work: UserWork,
) -> Plan {
    Plan {
        id,
        op,
        guard,
        needs_db,
        work: Work::Account(Box::new(work)),
    }
}

impl UserCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::List => "user list",
            Self::Create { .. } => "user create",
            Self::Drop { .. } => "user drop",
            Self::Superuser { .. } => "user superuser",
            Self::Replicator { .. } => "user replicator",
        }
    }

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::List => return Err(ShellError::Usage.into()),
            Self::Create {
                name,
                roles,
                database,
                yes,
            } => {
                valid(&[&name])?;
                let needs_db = database.is_some();
                let op = if needs_db {
                    "CreateUser"
                } else {
                    "CreateScramUser"
                };
                let work = UserWork::Create {
                    name,
                    roles,
                    database,
                    password: None,
                };
                account(id, op, Guard::Change { yes }, needs_db, work)
            }
            Self::Drop {
                name,
                if_exists,
                yes,
            } => {
                valid(&[&name])?;
                let op = ddl::drop_user(name.clone()).hmac(String::new());
                let op = if if_exists { op.if_exists() } else { op };
                Plan::admin(
                    id,
                    "DropUser",
                    Guard::UserDrop {
                        yes,
                        requested: name,
                        if_exists,
                    },
                    op.build().map_err(|_| ShellError::Usage)?,
                    Reply::Fields("drop_user"),
                )
            }
            Self::Superuser { name, state, yes } => {
                valid(&[&name])?;
                let work = UserWork::Superuser {
                    name,
                    on: state == Switch::On,
                };
                account(id, "SetSuperuser", Guard::Change { yes }, false, work)
            }
            Self::Replicator { name, state, yes } => {
                valid(&[&name])?;
                let work = UserWork::Replicator {
                    name,
                    on: state == Switch::On,
                };
                account(id, "SetReplicator", Guard::Change { yes }, false, work)
            }
        })
    }
}

impl GroupCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::Tree { .. } => "group tree",
            Self::Members => "group members",
            Self::Create { .. } => "group create",
            Self::Drop { .. } => "group drop",
            Self::Rename { .. } => "group rename",
            Self::Add { .. } => "group add",
            Self::Remove { .. } => "group remove",
        }
    }

    /// Plan a group change; the views belong to the access worker.
    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        let group = |name: String| GroupRef::Name { name };
        Ok(match self {
            Self::Tree { .. } | Self::Members => return Err(ShellError::Usage.into()),
            Self::Create { name, yes } => {
                valid(&[&name])?;
                let op = ddl::create_group(name)
                    .hmac(String::new())
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                Plan::admin(
                    id,
                    "CreateGroup",
                    Guard::Change { yes },
                    op,
                    Reply::Fields("create_group"),
                )
            }
            Self::Drop {
                name,
                if_exists,
                yes,
            } => {
                valid(&[&name])?;
                let loss = format!("the group {name} and every membership in it");
                let mut drop = ddl::drop_group(group(name)).hmac(String::new());
                if if_exists {
                    drop = drop.if_exists();
                }
                Plan::admin(
                    id,
                    "DropGroup",
                    Guard::Destroy { yes, loss },
                    drop.build().map_err(|_| ShellError::Usage)?,
                    Reply::Fields("drop_group"),
                )
            }
            Self::Rename { name, to, yes } => {
                valid(&[&name, &to])?;
                let op = ddl::rename_group(group(name), to)
                    .hmac(String::new())
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                Plan::admin(
                    id,
                    "RenameGroup",
                    Guard::Change { yes },
                    op,
                    Reply::Fields("rename_group"),
                )
            }
            Self::Add { name, user, yes } => {
                valid(&[&name, &user])?;
                let work = UserWork::Member {
                    group: name,
                    user,
                    add: true,
                };
                account(id, "AddGroupMember", Guard::Change { yes }, true, work)
            }
            Self::Remove { name, user, yes } => {
                valid(&[&name, &user])?;
                let work = UserWork::Member {
                    group: name,
                    user,
                    add: false,
                };
                account(id, "RemoveGroupMember", Guard::Change { yes }, true, work)
            }
        })
    }
}

impl RoleCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::Grant { .. } => "role grant",
            Self::Revoke { .. } => "role revoke",
        }
    }

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        let (op, label, yes) = match self {
            Self::Grant { role, user, yes } => {
                valid(&[&role, &user])?;
                let op = ddl::grant_role(role, user).hmac(String::new()).build();
                (op, "GrantRole", yes)
            }
            Self::Revoke { role, user, yes } => {
                valid(&[&role, &user])?;
                let op = ddl::revoke_role(role, user).hmac(String::new()).build();
                (op, "RevokeRole", yes)
            }
        };
        let op = op.map_err(|_| ShellError::Usage)?;
        Ok(Plan::admin(
            id,
            label,
            Guard::Change { yes },
            op,
            Reply::Ack,
        ))
    }
}

impl UserWork {
    pub(super) fn wants_password(&self) -> bool {
        matches!(self, Self::Create { .. })
    }

    pub(super) fn set_password(&mut self, new: Zeroizing<Vec<u8>>) {
        if let Self::Create { password, .. } = self {
            *password = Some(new);
        }
    }

    /// cancel-safe: NO — the account may already be changed.
    pub(super) async fn run(
        self,
        client: &SessionClient,
        db: Option<&str>,
    ) -> Result<Value, ShellError> {
        let sdk = client.sdk();
        match self {
            Self::Create {
                name,
                roles,
                database,
                password,
            } => {
                let password = password.ok_or(ShellError::InvalidSecret)?;
                let text = std::str::from_utf8(&password).map_err(|_| ShellError::InvalidSecret)?;
                // The server stores this form.
                let shown = output::sanitize(account_name(&name).as_ref().unwrap_or(&name));
                match database {
                    None => {
                        let secret = Zeroizing::new(text.to_owned());
                        let user_id = sdk
                            .create_scram_user(&name, secret, roles)
                            .await
                            .map_err(request_error)?;
                        Ok(json!({ "user": shown, "user_id": hex::encode(user_id) }))
                    }
                    Some(database) => {
                        let op = ddl::create_user(name, text.to_owned())
                            .roles(roles)
                            .database(database)
                            .hmac(String::new())
                            .build()
                            .map_err(|_| ShellError::Usage)?;
                        send(client, routing(db)?, op).await?;
                        Ok(json!({ "user": shown }))
                    }
                }
            }
            Self::Superuser { name, on } => {
                let shown = sdk
                    .set_superuser_stored_name(&name, on)
                    .await
                    .map_err(request_error)?;
                Ok(json!({ "user": output::sanitize(&shown), "superuser": on }))
            }
            Self::Replicator { name, on } => {
                let shown = sdk
                    .set_replicator_stored_name(&name, on)
                    .await
                    .map_err(request_error)?;
                Ok(json!({ "user": output::sanitize(&shown), "replicator": on }))
            }
            Self::Member { group, user, add } => {
                let db = routing(db)?;
                let users = sdk.list_users(db).await.map_err(request_error)?;
                let named = |name: &str| users.iter().find(|entry| entry.name == name);
                let principal = named(&user)
                    .or_else(|| named(&account_name(&user).ok()?))
                    .map(|entry| entry.principal64)
                    .ok_or(ShellError::UnknownPrincipal)?;
                let target = GroupRef::Name {
                    name: group.clone(),
                };
                let op = if add {
                    ddl::add_group_member(target, principal)
                        .hmac(String::new())
                        .build()
                } else {
                    ddl::remove_group_member(target, principal)
                        .hmac(String::new())
                        .build()
                }
                .map_err(|_| ShellError::Usage)?;
                send(client, db, op).await?;
                Ok(json!({
                    "group": output::sanitize(&group),
                    "user": output::sanitize(&user),
                    "user_id": principal.to_string(),
                    "member": add,
                }))
            }
        }
    }
}

//! Administrative commands planned as one remote operation each: accounts,
//! catalogue, stored code, replication, operator tools and migrations.

#[path = "objects/catalogue.rs"]
mod catalogue;
#[path = "objects/code.rs"]
mod code;
mod migrate;
#[path = "objects/named.rs"]
mod named;
mod operate;
mod plan;
#[path = "objects/replication.rs"]
mod replication;
#[path = "objects/schema.rs"]
mod schema;
mod users;

pub(in crate::shell) use catalogue::{DbCli, IndexCli, RepoCli, SchemaCli, TableCli};
pub(in crate::shell) use code::{FunctionCli, ValidatorCli};
pub(in crate::shell) use migrate::{plan_migration, MigrationStep};
pub(in crate::shell) use operate::{
    plan_changes, plan_wait, DdlCli, EngineMigrationCli, HoldsCli, ShapesCli,
};
pub(in crate::shell) use plan::{Guard, Plan, Refusal, Work};
pub(in crate::shell) use replication::ReplicationCli;
pub(in crate::shell) use users::{GroupCli, RoleCli, UserCli};

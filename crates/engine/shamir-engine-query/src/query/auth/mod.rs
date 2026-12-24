//! Auth DTOs (`shamir-query-types::auth`). Access is enforced by the DAC of
//! `ShamirDb::execute_as` (owner / group / mode), not here.

pub use shamir_query_types::auth::{
    Action, CreateUserOp, DropUserOp, Effect, GrantRoleOp, Permission, Resource, RevokeRoleOp,
    Role, SecretString, User,
};

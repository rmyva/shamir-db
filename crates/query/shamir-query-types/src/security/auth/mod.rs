//! Auth-related DTOs (User, Role, Permission).

pub mod auth_key;
pub mod types;

pub use shamir_types::secret::SecretString;
pub use types::{
    Action, CreateUserOp, DropUserOp, Effect, GrantRoleOp, Permission, Resource, RevokeRoleOp,
    Role, User,
};

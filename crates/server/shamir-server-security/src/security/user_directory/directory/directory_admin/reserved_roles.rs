//! Names that are no roles. A role is a label and carries no right; each of
//! these names stands for a flag of the account with an operation of its own.

use shamir_connect::common::error::{Error, Result};

const SUPERUSER: &str =
    "\"superuser\" is a reserved role name — use SetSuperuser to grant/revoke superuser status";
const REPLICATOR: &str =
    "\"replicator\" is a reserved role name — use SetReplicator to grant/revoke replication access";

/// Why `role` is no role; `None` for every other name.
pub(crate) fn reserved_role(role: &str) -> Option<&'static str> {
    match role {
        "superuser" => Some(SUPERUSER),
        "replicator" => Some(REPLICATOR),
        _ => None,
    }
}

/// Refuses a list of roles that holds a reserved name. Every writer of roles
/// asks here before it writes anything.
pub fn refuse_reserved_roles<R: AsRef<str>>(roles: &[R]) -> Result<()> {
    match roles.iter().find_map(|role| reserved_role(role.as_ref())) {
        Some(why) => Err(Error::InvalidInput(why)),
        None => Ok(()),
    }
}

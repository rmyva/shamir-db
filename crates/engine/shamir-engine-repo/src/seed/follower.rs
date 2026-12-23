//! Who a journal hold belongs to.

use serde::{Deserialize, Serialize};

/// A pulling replica as its source knows it: the account the session proved,
/// and the replica's own id, which only separates replicas that share an
/// account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedFollower {
    pub user_id: [u8; 16],
    pub user: String,
    pub follower_id: String,
    pub node_id: String,
}

impl SeedFollower {
    /// Id of this follower's hold; never equals a manifest digest.
    pub fn hold_id(&self) -> String {
        format!(
            "f:{:032x}:{}",
            u128::from_be_bytes(self.user_id),
            self.follower_id
        )
    }
}

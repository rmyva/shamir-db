//! One replication pull, as far as journal holds are concerned.

use super::follower::SeedFollower;

#[derive(Debug, Clone, Copy)]
pub struct HoldPull<'a> {
    pub follower: &'a SeedFollower,
    /// Manifest digest of the seed the follower was installed from.
    pub seed_digest: Option<&'a str>,
    /// First version the follower asks for.
    pub from_version: u64,
    /// Settled head of the source.
    pub head: u64,
    /// Highest version of the certified recovery gap.
    pub gap_through: Option<u64>,
    pub now_ms: u64,
}

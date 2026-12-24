//! Source-side holds that keep a replica's first load resumable.
//!
//! A replica that loads a repository from source version `V` needs every
//! journal version from `V + 1`. Journal rows are never purged; what takes
//! them away is a recovery gap certified by WAL retention overflow
//! (`declare_gap`). While a hold is live, retention certifies no gap at or
//! above its floor.
//!
//! An export leaves one hold, named by the manifest digest, for followers not
//! seen yet; pulls never change it. Each follower that names itself gets its
//! own hold with its first pull: from the export's hold, or, starting from
//! version 0, on its own. A follower's hold is extended only while its
//! position advances and is removed when it reaches the head. Holds are
//! durable (the source restarts between export and catch-up), expire on their
//! own, and are given up when they keep more WAL than the byte limit.
//!
//! Callers serialise writers: online through the repository's hold mutex,
//! offline through the maintenance lock.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};

use super::follower::SeedFollower;
use super::pull::HoldPull;
use crate::record_blob;

const HOLD_PREFIX: &str = "__meta__/seed_source/hold/";
const MAX_HOLD_RECORD_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedHold {
    /// Manifest digest for an export's hold (the artifact id while it runs),
    /// [`SeedFollower::hold_id`] for a follower's.
    pub id: String,
    /// First source version the replica still needs.
    pub floor: u64,
    /// Lifetime granted at creation and by every extension.
    pub ttl_secs: u64,
    pub expires_at_ms: u64,
    /// Set until the export publishes its manifest.
    pub exporting: bool,
    /// `None` for an export's hold.
    pub follower: Option<SeedFollower>,
    /// A follower's hold that expired, was given up or cancelled. It holds
    /// nothing and is kept so that the follower does not take a new one.
    pub ended: bool,
}

impl SeedHold {
    pub const DEFAULT_HOURS: u32 = 72;
    pub const MAX_HOURS: u32 = 720;
    /// Holds in force per repository, counted separately for exports and for
    /// followers. At its bound an export fails and a new follower pulls without
    /// a hold.
    pub const MAX_PER_REPO: usize = 64;
    /// Follower holds in force for one account.
    pub const MAX_PER_ACCOUNT: usize = 8;
    /// A hold may keep this many times `wal_retention_max_bytes` of WAL.
    pub const KEPT_BYTES_PER_CAP: u64 = 4;

    pub fn new(id: impl Into<String>, floor: u64, ttl_secs: u64, now_ms: u64) -> Self {
        Self {
            id: id.into(),
            floor,
            ttl_secs,
            expires_at_ms: now_ms.saturating_add(ttl_secs.saturating_mul(1000)),
            exporting: false,
            follower: None,
            ended: false,
        }
    }

    /// Wall clock in Unix milliseconds: expiry has to survive restarts.
    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
            })
    }

    pub fn is_live(&self, now_ms: u64) -> bool {
        now_ms < self.expires_at_ms
    }

    pub async fn save(&self, store: &Arc<dyn Store>) -> DbResult<()> {
        self.put(store).await?;
        store.flush().await
    }

    /// Unflushed: for updates a crash may lose without releasing anything.
    async fn put(&self, store: &Arc<dyn Store>) -> DbResult<()> {
        let bytes = record_blob::encode(self)
            .map_err(|error| DbError::Codec(format!("seed hold: {error}")))?;
        store.set(key(&self.id), Bytes::from(bytes)).await?;
        Ok(())
    }

    pub async fn load(store: &Arc<dyn Store>, id: &str) -> DbResult<Option<Self>> {
        match store.get(key(id)).await {
            Ok(bytes) => decode(&bytes).map(Some),
            Err(DbError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Remove the record; `true` when one existed.
    pub async fn release(store: &Arc<dyn Store>, id: &str) -> DbResult<bool> {
        let existed = store.remove(key(id)).await?;
        if existed {
            store.flush().await?;
        }
        Ok(existed)
    }

    /// Every stored record, expired and ended ones included.
    pub async fn list(store: &Arc<dyn Store>) -> DbResult<Vec<Self>> {
        let mut stream = store.scan_prefix_stream(Bytes::from_static(HOLD_PREFIX.as_bytes()), 64);
        let mut holds = Vec::new();
        while let Some(batch) = stream.next().await {
            for (_, bytes) in batch? {
                holds.push(decode(&bytes)?);
            }
        }
        Ok(holds)
    }

    /// The holds in force, after retiring those whose time is over.
    pub async fn sweep(store: &Arc<dyn Store>, now_ms: u64) -> DbResult<Vec<Self>> {
        let mut active = Vec::new();
        for hold in Self::list(store).await? {
            match (hold.is_live(now_ms), hold.ended) {
                (true, false) => active.push(hold),
                (true, true) => {}
                (false, true) => {
                    Self::release(store, &hold.id).await?;
                }
                (false, false) => {
                    hold.log_expired();
                    hold.end(store, now_ms).await?;
                }
            }
        }
        Ok(active)
    }

    /// Lowest floor among the holds in force.
    pub async fn live_floor(store: &Arc<dyn Store>, now_ms: u64) -> DbResult<Option<u64>> {
        let (floor, _) = Self::floor_within(store, now_ms, u64::MAX, |_| 0).await?;
        Ok(floor)
    }

    /// [`Self::live_floor`] after giving up every hold that keeps more than
    /// `limit` bytes; `kept(floor)` measures them. Also returns how many were
    /// given up.
    pub async fn floor_within(
        store: &Arc<dyn Store>,
        now_ms: u64,
        limit: u64,
        kept: impl Fn(u64) -> u64,
    ) -> DbResult<(Option<u64>, u64)> {
        let mut floor: Option<u64> = None;
        let mut given_up = 0;
        for hold in Self::sweep(store, now_ms).await? {
            let bytes = kept(hold.floor);
            if bytes > limit {
                log::warn!(
                    "journal hold {} given up: it keeps {bytes} bytes of WAL from version {}, \
                     over the limit of {limit}",
                    hold.id,
                    hold.floor
                );
                hold.end(store, now_ms).await?;
                given_up += 1;
            } else {
                floor = Some(floor.map_or(hold.floor, |lowest| lowest.min(hold.floor)));
            }
        }
        Ok((floor, given_up))
    }

    /// End every hold that needs a version at or below `through`, because the
    /// journal limit cuts it. Returns how many were ended.
    pub async fn give_up_through(
        store: &Arc<dyn Store>,
        now_ms: u64,
        through: u64,
    ) -> DbResult<u64> {
        let mut given_up = 0;
        for hold in Self::sweep(store, now_ms).await? {
            if hold.floor <= through {
                log::warn!(
                    "journal hold {} given up: the journal limit cuts version {} it needs",
                    hold.id,
                    hold.floor
                );
                hold.end(store, now_ms).await?;
                given_up += 1;
            }
        }
        Ok(given_up)
    }

    /// End hold `id` on an operator's request; `None` if none is in force.
    pub async fn cancel(store: &Arc<dyn Store>, id: &str, now_ms: u64) -> DbResult<Option<Self>> {
        let Some(hold) = Self::load(store, id).await? else {
            return Ok(None);
        };
        if hold.ended || !hold.is_live(now_ms) {
            return Ok(None);
        }
        hold.clone().end(store, now_ms).await?;
        Ok(Some(hold))
    }

    /// Whether an export may add its hold; followers' holds do not count.
    pub async fn room_for_export(store: &Arc<dyn Store>, now_ms: u64) -> DbResult<bool> {
        let holds = Self::sweep(store, now_ms).await?;
        let exports = holds.iter().filter(|hold| hold.follower.is_none());
        Ok(exports.count() < Self::MAX_PER_REPO)
    }

    /// Apply one pull to the follower's own hold. No other hold changes.
    pub async fn track(store: &Arc<dyn Store>, pull: &HoldPull<'_>) -> DbResult<()> {
        let now_ms = pull.now_ms;
        let id = pull.follower.hold_id();
        if let Some(mut hold) = Self::load(store, &id).await? {
            if pull.from_version > pull.head {
                Self::release(store, &id).await?;
                log::info!(
                    "journal hold {id} released: the replica reached version {}",
                    pull.head
                );
                return Ok(());
            }
            let lifetime_ms = hold.ttl_secs.saturating_mul(1000);
            // One durable expiry write per 1/16 of the lifetime, not one per pull.
            let due = hold.expires_at_ms.saturating_sub(now_ms) < lifetime_ms - lifetime_ms / 16;
            if hold.is_live(now_ms) {
                if hold.ended {
                    // Stays ended for as long as the follower keeps pulling.
                    if due {
                        hold.expires_at_ms = now_ms.saturating_add(lifetime_ms);
                        hold.save(store).await?;
                    }
                } else if pull.from_version > hold.floor {
                    hold.floor = pull.from_version;
                    if due {
                        hold.expires_at_ms = now_ms.saturating_add(lifetime_ms);
                        hold.save(store).await?;
                    } else {
                        hold.put(store).await?;
                    }
                }
                return Ok(());
            }
            if !hold.ended {
                hold.log_expired();
                return hold.end(store, now_ms).await;
            }
            Self::release(store, &id).await?;
        }
        Self::take(store, pull, id).await
    }

    /// A follower's first hold, if this pull is the start of a first load.
    async fn take(store: &Arc<dyn Store>, pull: &HoldPull<'_>, id: String) -> DbResult<()> {
        let gone = pull
            .gap_through
            .is_some_and(|through| through >= pull.from_version);
        // An ad-hoc pull names no follower, so there is nobody to hold for.
        if pull.follower.follower_id.is_empty() || pull.from_version > pull.head || gone {
            return Ok(());
        }
        let exported = match pull.seed_digest {
            Some(digest) => Self::load(store, digest).await?.filter(|hold| {
                hold.follower.is_none()
                    && hold.is_live(pull.now_ms)
                    && pull.from_version <= hold.floor
            }),
            None => None,
        };
        let ttl_secs = match exported {
            Some(hold) => hold.ttl_secs,
            // From version 0, without a seed.
            None if pull.from_version <= 1 => u64::from(Self::DEFAULT_HOURS) * 3600,
            None => return Ok(()),
        };
        let (mut followers, mut own) = (0, 0);
        for hold in Self::sweep(store, pull.now_ms).await? {
            if let Some(follower) = hold.follower {
                followers += 1;
                own += usize::from(follower.user_id == pull.follower.user_id);
            }
        }
        if own >= Self::MAX_PER_ACCOUNT || followers >= Self::MAX_PER_REPO {
            log::warn!(
                "journal hold {id} refused: {own} follower holds for this account (at most {}), \
                 {followers} in the repository (at most {}); cancel one to make room",
                Self::MAX_PER_ACCOUNT,
                Self::MAX_PER_REPO
            );
            return Ok(());
        }
        let mut hold = Self::new(id, pull.from_version, ttl_secs, pull.now_ms);
        hold.follower = Some(pull.follower.clone());
        hold.save(store).await
    }

    /// An export's hold is removed; a follower's stays as ended.
    async fn end(mut self, store: &Arc<dyn Store>, now_ms: u64) -> DbResult<()> {
        if self.follower.is_none() {
            Self::release(store, &self.id).await?;
            return Ok(());
        }
        self.ended = true;
        self.expires_at_ms = now_ms.saturating_add(self.ttl_secs.saturating_mul(1000));
        self.save(store).await
    }

    fn log_expired(&self) {
        log::warn!(
            "journal hold {} expired without progress; the source no longer keeps versions \
             from {} for it",
            self.id,
            self.floor
        );
    }
}

fn key(id: &str) -> RecordKey {
    RecordKey::from_slice(format!("{HOLD_PREFIX}{id}").as_bytes())
}

fn decode(bytes: &[u8]) -> DbResult<SeedHold> {
    record_blob::decode(bytes, MAX_HOLD_RECORD_BYTES)
        .map_err(|error| DbError::Codec(format!("seed hold: {error}")))
}

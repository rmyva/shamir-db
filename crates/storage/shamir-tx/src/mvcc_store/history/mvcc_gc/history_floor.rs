//! The floor of a table's history: a read below it would miss a removed
//! version. It is stored in the history log, together with the removals.

use std::sync::atomic::{fence, Ordering};

use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{KvOp, RecordKey};

use super::super::super::MvccStore;
use crate::repo_tx_gate::SnapshotGuard;

/// Neither a version key nor a commit-time key: both are at least 9 bytes.
const FLOOR_KEY: [u8; 2] = [0x00, b'F'];

fn floor_key() -> RecordKey {
    Bytes::from_static(&FLOOR_KEY).into()
}

pub(super) fn floor_op(floor: u64) -> KvOp {
    KvOp::Set(floor_key(), Bytes::copy_from_slice(&floor.to_le_bytes()))
}

impl MvccStore {
    /// The floor; `0` while nothing was removed (also for a data directory
    /// written before the floor was kept).
    pub async fn history_floor(&self) -> DbResult<u64> {
        if !self.history_floor_loaded.load(Ordering::Acquire) {
            match self.history.get(floor_key()).await {
                Ok(value) => {
                    if let Some(bytes) = value.first_chunk::<8>() {
                        self.history_floor
                            .fetch_max(u64::from_le_bytes(*bytes), Ordering::AcqRel);
                    }
                }
                Err(DbError::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
            self.history_floor_loaded.store(true, Ordering::Release);
        }
        Ok(self.history_floor.load(Ordering::Acquire))
    }

    /// Raise the floor in memory; returns the value to store, if any.
    pub(super) async fn raise_history_floor(&self, to: u64) -> DbResult<Option<u64>> {
        if to == 0 {
            return Ok(None);
        }
        let before = self.history_floor().await?;
        if to <= before {
            return Ok(None);
        }
        self.history_floor.fetch_max(to, Ordering::AcqRel);
        // Pairs with the fence of `pin_as_of`.
        fence(Ordering::SeqCst);
        Ok(Some(self.history_floor.load(Ordering::Acquire)))
    }

    /// Removals land in any order: write again while a lower value may be last.
    pub(super) async fn settle_history_floor(&self, mut stored: u64) -> DbResult<()> {
        loop {
            let now = self.history_floor.load(Ordering::Acquire);
            if now <= stored {
                return Ok(());
            }
            self.history.transact(vec![floor_op(now)]).await?;
            stored = now;
        }
    }

    /// Keep what a read as of `version` needs for as long as the guard lives.
    /// Refused below the floor, unless a snapshot holds that version.
    pub async fn pin_as_of(&self, version: u64) -> DbResult<SnapshotGuard> {
        let pin = self.gate.pin_scan(|| version);
        fence(Ordering::SeqCst);
        let floor = self.history_floor().await?;
        if version < floor && !self.gate.holds_snapshot(version) {
            return Err(DbError::AsOfBelowHistoryFloor {
                requested: version,
                floor,
            });
        }
        Ok(pin)
    }
}

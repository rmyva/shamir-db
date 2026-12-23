//! Per-table history retention, persisted in `info_store` so that it survives
//! a restart, a rename and a backup. The repository loads it into the table's
//! `MvccStore` on open, before anything can purge under the default.

use std::sync::Arc;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use shamir_engine_repo::meta::{MetaEnvelope, MetaError, MetaKey};
use shamir_engine_repo::RepoWritePermit;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::Retention;

use crate::table_manager::TableManager;

/// Stored form. The envelope codec is positional: never skip a field.
#[derive(Serialize, Deserialize)]
struct StoredRetention {
    max_age_secs: Option<u64>,
    max_count: Option<u64>,
    min_count: Option<u64>,
}

fn retention_key() -> RecordKey {
    RecordKey::from_slice(MetaKey::Retention.as_record_id().as_bytes())
}

fn convert(err: MetaError) -> DbError {
    DbError::Codec(format!("retention codec: {err}"))
}

/// Read the stored policy. `None` means none was ever set (also every data
/// directory written before the policy was persisted).
pub async fn load(info_store: &Arc<dyn Store>) -> DbResult<Option<Retention>> {
    match info_store.get(retention_key()).await {
        Ok(bytes) => {
            let stored: StoredRetention = MetaEnvelope::open(&bytes).map_err(convert)?;
            Ok(Some(Retention {
                max_age_secs: stored.max_age_secs,
                max_count: stored.max_count,
                min_count: stored.min_count,
            }))
        }
        Err(DbError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Write the policy and flush it. Does not touch any live `MvccStore`.
pub async fn save(info_store: &Arc<dyn Store>, policy: &Retention) -> DbResult<()> {
    let bytes = MetaEnvelope::new(StoredRetention {
        max_age_secs: policy.max_age_secs,
        max_count: policy.max_count,
        min_count: policy.min_count,
    })
    .encode()
    .map_err(convert)?;
    info_store.set(retention_key(), Bytes::from(bytes)).await?;
    info_store.flush().await
}

impl TableManager {
    /// The stored history retention, if one was ever set.
    pub async fn retention_config(&self) -> DbResult<Option<Retention>> {
        load(&self.info_store).await
    }

    /// Persist the history retention, then apply it to the live store.
    ///
    /// cancel-safe: NO — a cancellation between the two leaves the live policy
    /// behind the stored one until the next open.
    pub async fn set_retention(&self, policy: Retention) -> DbResult<()> {
        let permit = self.admit().await?;
        self.set_retention_admitted(policy, &permit).await
    }

    /// Admitted twin of [`Self::set_retention`]. The repository permit also
    /// orders concurrent changes, so stored and live policy cannot cross.
    #[doc(hidden)]
    pub async fn set_retention_admitted(
        &self,
        policy: Retention,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        self.write_domain.debug_check_permit(permit);
        self.ensure_attached()?;
        policy.validate().map_err(DbError::Validation)?;
        save(&self.info_store, &policy).await?;
        if let Some(mvcc) = self.mvcc_store() {
            mvcc.set_retention(policy).map_err(DbError::Validation)?;
        }
        Ok(())
    }
}

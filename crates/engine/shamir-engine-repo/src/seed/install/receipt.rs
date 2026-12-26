use std::sync::Arc;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};

use crate::meta::recovery_marker::{load_last_committed, load_next_tx_id_snapshot};
use crate::meta::repl::bookmark_v3::load_bookmark_v3;
use crate::meta::repl_bookmark::load_replication_bookmark;
use crate::meta::repo_identity::RepoIdentity;
use crate::record_blob;

const RECEIPT_KEY: &[u8] = b"__meta__/seed_install/receipt";
const DETACHED_KEY: &[u8] = b"__meta__/seed_install/detached";

/// Record key of the seed-install receipt.
/// Cross-crate seam: engine-side follower abandonment (#2626) retires the
/// stale seed provenance atomically with the v3 bookmark record.
pub fn install_receipt_key() -> RecordKey {
    RecordKey::from_slice(RECEIPT_KEY)
}

/// Durable proof that a once-Complete seed image was engine-side detached
/// (#2626): the seed receipt and the follower v3 bookmark were retired
/// together in one atomic batch. Written ONLY for a validated `Complete`
/// state; `Installing` or malformed state refuses the retirement instead.
/// Private: reach it through [`encode_detached_marker`] / the strict
/// validation in [`detached_marker_valid`].
#[derive(Debug, Serialize, Deserialize)]
struct SeedDetached {
    tag: u16,
}

/// Marker format tag; a decodable record with any other tag is a format
/// corruption refusal, not a pass.
const SEED_DETACHED_TAG: u16 = 1;

/// Key of the detached-seed marker.
pub fn detached_marker_key() -> RecordKey {
    RecordKey::from_slice(DETACHED_KEY)
}

/// Encoded detached-seed marker for the abandonment batch.
pub fn encode_detached_marker() -> DbResult<Vec<u8>> {
    record_blob::encode(&SeedDetached {
        tag: SEED_DETACHED_TAG,
    })
    .map_err(record_error)
}

/// True when the detached-seed marker decodes strictly with the known tag
/// AND the floors it certifies are intact (no v3 bookmark, recovery floors
/// ≥ 1). Anything else is refusal evidence, never a silent pass.
async fn detached_marker_valid(store: &Arc<dyn Store>) -> DbResult<bool> {
    let bytes = match store.get(RecordKey::from_slice(DETACHED_KEY)).await {
        Ok(bytes) => bytes,
        Err(DbError::NotFound(_)) => return Ok(false),
        Err(error) => return Err(error),
    };
    let marker: SeedDetached =
        record_blob::decode(&bytes, MAX_RECEIPT_RECORD_BYTES).map_err(record_error)?;
    if marker.tag != SEED_DETACHED_TAG {
        return Err(DbError::Codec("unknown detached-seed marker tag".into()));
    }
    Ok(load_last_committed(store).await?.unwrap_or(0) >= 1
        && load_next_tx_id_snapshot(store).await?.unwrap_or(0) >= 1
        && load_bookmark_v3(store).await?.is_none())
}

/// Name every seed-receipt refusal carries.
const RECEIPT_RECORD: &str = "seed receipt";
/// Metadata budget of one receipt record, enforced BEFORE any decoding.
const MAX_RECEIPT_RECORD_BYTES: usize = 32 * 1024;

/// Source evidence is deliberately separate from the destination RepoIdentity.
/// Digests are public integrity identifiers, not authentication credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedReceipt {
    pub artifact_digest: String,
    pub source_db: String,
    pub source_repo: String,
    pub source_identity: RepoIdentity,
    pub schema_digest: String,
    pub source_version: u64,
    pub local_baseline: u64,
}

impl SeedReceipt {
    pub fn validate(&self) -> DbResult<()> {
        let digest = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        // Epoch zero is a fresh repository incarnation, not a reserved commit version.
        if !digest(&self.artifact_digest)
            || !digest(&self.schema_digest)
            || self.source_db.is_empty()
            || self.source_repo.is_empty()
            || self.source_db.len() > 4096
            || self.source_repo.len() > 4096
            || self.source_version == 0
            || self.source_version == u64::MAX
            || self.local_baseline != 1
        {
            return Err(DbError::Codec("invalid seed receipt".into()));
        }
        Ok(())
    }
}

/// Every seed-receipt refusal, in the `DbError::Codec` shape the seed and
/// replication callers expect. An over-budget record keeps its own message:
/// the budget is a metadata policy, not a decode failure.
fn record_error(error: record_blob::RecordBlobError) -> DbError {
    match error {
        record_blob::RecordBlobError::TooLarge { .. } => {
            DbError::Codec("seed receipt exceeds metadata budget".into())
        }
        other => DbError::Codec(format!("{RECEIPT_RECORD}: {other}")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SeedInstallState {
    Installing(SeedReceipt),
    Complete(SeedReceipt),
}

impl SeedInstallState {
    pub async fn load(store: &Arc<dyn Store>) -> DbResult<Option<Self>> {
        match store.get(RecordKey::from_slice(RECEIPT_KEY)).await {
            Ok(bytes) => {
                let state: Self =
                    record_blob::decode(&bytes, MAX_RECEIPT_RECORD_BYTES).map_err(record_error)?;
                match &state {
                    Self::Installing(receipt) | Self::Complete(receipt) => receipt.validate()?,
                }
                Ok(Some(state))
            }
            Err(DbError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    // Cross-crate seam: the seed image writer (shamir-engine) persists the
    // install state.
    pub async fn save(&self, store: &Arc<dyn Store>) -> DbResult<()> {
        let bytes = record_blob::encode(self).map_err(record_error)?;
        store
            .set(RecordKey::from_slice(RECEIPT_KEY), Bytes::from(bytes))
            .await?;
        store.flush().await
    }

    /// Pre-registry gate. The catalogue/staging owner supplies designation;
    /// an ordinary repository with no seed state remains admissible.
    pub async fn require_complete(
        store: &Arc<dyn Store>,
        install_designated: bool,
    ) -> DbResult<Option<SeedReceipt>> {
        match Self::load(store).await? {
            Some(Self::Complete(receipt)) => {
                Self::validate_progress(store, &receipt).await?;
                Ok(Some(receipt))
            }
            Some(Self::Installing(_)) => {
                Err(DbError::Storage("seed installation is incomplete".into()))
            }
            None if install_designated => {
                // A detached seed image (#2626) keeps booting as an ORDINARY
                // repo: explicit marker, no v3 bookmark, intact floors. A
                // designated seed without the marker still fails, and no
                // receipt is ever returned — the installer cannot reuse the
                // retired seed.
                if detached_marker_valid(store).await? {
                    Ok(None)
                } else {
                    Err(DbError::Storage(
                        "designated seed image has no Complete receipt".into(),
                    ))
                }
            }
            None => Ok(None),
        }
    }

    async fn validate_progress(store: &Arc<dyn Store>, receipt: &SeedReceipt) -> DbResult<()> {
        if load_last_committed(store).await?.unwrap_or(0) < 1
            || load_next_tx_id_snapshot(store).await?.unwrap_or(0) < 1
            || load_replication_bookmark(store).await? < receipt.source_version
        {
            return Err(DbError::Storage(
                "Complete seed has inconsistent recovery floors".into(),
            ));
        }
        Ok(())
    }

    /// Exact retries finish publication, never replay rows into this image.
    pub async fn completed_retry(store: &Arc<dyn Store>, expected: &SeedReceipt) -> DbResult<bool> {
        expected.validate()?;
        match Self::load(store).await? {
            Some(Self::Complete(actual)) if actual == *expected => {
                Self::validate_progress(store, expected).await?;
                // A prior failed flush can leave Complete in the live view.
                store.flush().await?;
                Ok(true)
            }
            Some(Self::Complete(_)) => Err(DbError::Storage("conflicting seed receipt".into())),
            Some(Self::Installing(_)) => Err(DbError::Storage(
                "incomplete seed requires fresh staging".into(),
            )),
            None => Ok(false),
        }
    }
}

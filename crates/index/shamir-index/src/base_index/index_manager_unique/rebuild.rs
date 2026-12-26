//! Rebuild of a unique index under its live definition.

use bytes::Bytes;
use futures::StreamExt;
use shamir_storage::error::DbResult;
use shamir_storage::types::RecordKey;
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
use shamir_types::types::common::{new_set, TSet};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::base_index::index_definition::IndexDefinition;
use crate::base_index::index_keys::build_index_key_from_record;
use crate::base_index::index_manager::IndexManager;
use crate::base_index::index_record_key::IndexRecordKey;
use crate::IndexState;

impl IndexManager {
    /// Keep the definition but trust none of its postings: reads skip it and
    /// writes of its fields are refused.
    pub async fn set_unique_index_failed(&self, name_interned: u64) -> DbResult<()> {
        let Some(mut def) = self.indexes_unique.get_index(name_interned) else {
            return Ok(());
        };
        def.state = IndexState::Failed;
        self.indexes_unique.add_index(def);
        self.bump_generation();
        self.save_index_info_unique().await
    }

    /// Rewrite the postings from `records`, then remove those no record owns.
    ///
    /// The definition is never removed and every owner keeps its posting all
    /// along, so uniqueness holds through a failure or a stop. Duplicates fail
    /// before anything is written. The caller holds writers out.
    pub async fn rebuild_unique_index(
        &self,
        mut def: IndexDefinition,
        records: &[(RecordId, InnerValue)],
    ) -> DbResult<()> {
        def.state = IndexState::Ready;
        self.create_unique_index_from_records_borrowed(def.clone(), records)
            .await?;

        let mut owned: TSet<Bytes> = new_set();
        for (_, value) in records {
            if let Some((key, _)) =
                build_index_key_from_record(true, def.name_interned, value, &def.paths)
            {
                owned.insert(key.to_bytes());
            }
        }
        let key = IndexRecordKey::new(true, def.name_interned);
        for prefix in [key.to_prefix_bytes(), key.to_legacy_prefix_bytes()] {
            let mut stream = self.info_store.scan_prefix_stream(prefix, FULL_SCAN_BATCH);
            while let Some(batch) = stream.next().await {
                let stale: Vec<RecordKey> = batch?
                    .into_iter()
                    .map(|(key, _)| key)
                    .filter(|key| {
                        let bytes: &[u8] = key.as_ref();
                        !owned.contains(bytes)
                    })
                    .collect();
                if !stale.is_empty() {
                    self.info_store.remove_many(stale).await?;
                }
            }
        }
        Ok(())
    }
}

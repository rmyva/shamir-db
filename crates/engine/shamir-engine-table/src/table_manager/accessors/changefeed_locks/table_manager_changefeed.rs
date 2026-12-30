use shamir_collections::TFxMap;

use crate::table_manager::TableManager;

impl TableManager {
    /// Deferred writes record their SSI footprint before settlement. They do
    /// not eagerly advance publication; VersionGuard completion advances only
    /// the contiguous floor, after any lower unfinished write settles.
    pub(crate) fn record_nontx_ssi_footprint_deferred(
        &self,
        commit_version: u64,
        index_ops: &[shamir_tx::IndexWriteOp],
    ) {
        let Some(cf) = &self.changefeed else {
            return;
        };
        if commit_version == 0 {
            return;
        }

        let mut footprint = shamir_tx::TableWriteFootprint {
            touched: true,
            inserted_index_keys: Vec::with_capacity(index_ops.len()),
        };
        for op in index_ops {
            if let shamir_tx::IndexWriteOp::SetPosting { key, .. } = op {
                footprint.inserted_index_keys.push(key.clone());
            }
        }
        footprint.inserted_index_keys.sort_unstable();

        cf.gate.record_commit_writes(shamir_tx::CommitWriteRecord {
            commit_version,
            per_table: TFxMap::from_iter([(self.table_token(), footprint)]),
        });
    }
}

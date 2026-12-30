use shamir_collections::TFxMap;

use crate::table_manager::TableManager;

impl TableManager {
    /// Record what a direct write W (one row or a whole batch) changed, for the
    /// predicate check of Serializable transactions. Called when the rows are
    /// durable, BEFORE the first index entry of W and before its first version
    /// settles: whoever sees anything of W finds this record.
    ///
    /// Between this call and the last settlement no cycle passes. Let T be a
    /// Serializable transaction that missed W or a part of it. It holds the
    /// commit lock from validation to publication and checks every record above
    /// its snapshot, settled or not, however much of a batch has settled:
    /// * T validates after this call: it finds the record and aborts.
    /// * T validates before it: W has no index entry and no settled version,
    ///   nobody has seen W, T goes before W. A Serializable transaction that
    ///   sees W later but misses T opens after that validation, so it validates
    ///   after T has published, finds the footprint or the rows of T and
    ///   aborts: W -> .. -> T cannot close.
    ///
    /// Not skipped when no Serializable snapshot is open: one can open below W
    /// until W settles. [`Self::retire_nontx_ssi_footprint`] keeps the log to
    /// the writes that overlap and those above the oldest open snapshot.
    ///
    /// Without a repository gate or an `MvccStore` (version `0`) a no-op.
    pub(crate) fn record_nontx_ssi_footprint(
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

        // Only new postings can enter a predicate's range; `touched` alone
        // answers a table scan.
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

    /// Drop the footprints that no open or opening snapshot is below, after a
    /// direct write has settled.
    pub(crate) fn retire_nontx_ssi_footprint(&self) {
        if let Some(cf) = &self.changefeed {
            cf.gate.retire_commit_writes();
        }
    }
}

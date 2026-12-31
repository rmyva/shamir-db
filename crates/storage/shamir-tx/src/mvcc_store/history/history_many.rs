//! The version log for many rows at once: their timelines, and the versions of
//! the rows that a read has returned.

use bytes::Bytes;
use futures::future::try_join_all;
use futures::StreamExt;
use shamir_collections::{TFxMap, TFxSet};
use shamir_storage::error::DbResult;
use shamir_storage::types::RecordKey;
use shamir_tunables::store_defaults::HISTORY_SCAN_BATCH;

use super::super::{ts_key, MvccStore};
use super::mvcc_gc::decode_commit_time;
use super::version_entry::VersionEntry;
use crate::repo_tx_gate::SnapshotGuard;
use crate::version_codec::{decode_version_key, encode_version_key};

/// Rows whose version is looked up in the log at once.
const LOOKUPS_AT_ONCE: usize = 16;

/// Entries asked per trip when walking back from the newest version of a row.
const WALK_BACK_BATCH: usize = 4;
const WALK_BACK_MAX_BATCH: usize = 64;

/// When a read was made whose versions are asked for.
#[derive(Clone, Copy, Debug)]
pub enum ReadSince {
    /// After this version was the committed one, which is pinned since.
    After(u64),
    /// As of this version, in a transaction.
    AsOf(u64),
}

impl MvccStore {
    /// Keep the versions that a read beginning now can meet, for
    /// [`versions_of_read`](Self::versions_of_read).
    pub fn pin_current(&self) -> SnapshotGuard {
        let gate = &self.inner.gate;
        gate.pin_scan(|| gate.last_committed())
    }

    /// The versions of the rows a read returned, in their order: not
    /// [`version_of`](Self::version_of) them, which can be newer.
    ///
    /// With the bytes the read returned for a row that had a version above that
    /// of `read` by then. Bytes that no version has are not stored yet: they
    /// count as the row of that version.
    ///
    /// Rows with no supplied bytes and a cached version at or before `read`
    /// cost nothing. A missing cell needs one history seek; supplied bytes may
    /// require a backward walk through that row's later versions.
    /// Not [`history_of_many`](Self::history_of_many), which reads all rows
    /// between the first and the last one.
    pub async fn versions_of_read(
        &self,
        read: ReadSince,
        rows: &[(&[u8], Option<Bytes>)],
    ) -> DbResult<Vec<u64>> {
        let (ReadSince::After(since) | ReadSince::AsOf(since)) = read;
        let mut versions = Vec::with_capacity(rows.len());
        let mut unknown = Vec::new();
        for (at, (key, bytes)) in rows.iter().enumerate() {
            let known = self.version_of(key);
            if bytes.is_some() || known == 0 || known > since {
                unknown.push(at);
            }
            versions.push(known);
        }
        for some in unknown.chunks(LOOKUPS_AT_ONCE) {
            let found = try_join_all(some.iter().map(|&at| {
                let (key, bytes) = &rows[at];
                self.version_of_read(read, since, key, bytes.as_ref())
            }));
            for (&at, version) in some.iter().zip(found.await?) {
                versions[at] = version;
            }
        }
        Ok(versions)
    }

    async fn version_of_read(
        &self,
        read: ReadSince,
        since: u64,
        key: &[u8],
        bytes: Option<&Bytes>,
    ) -> DbResult<u64> {
        // The newest one with the bytes: a write that compares with an older one
        // would be refused for nothing.
        if let (ReadSince::After(_), Some(bytes)) = (read, bytes) {
            if let Some(version) = self.newest_version_with(key, since, bytes).await? {
                return Ok(version);
            }
        }
        let (version, value) = self.get_at_versioned(key, since).await?;
        // Only now, as the row can have been written many times since then.
        if let (ReadSince::AsOf(_), Some(bytes)) = (read, bytes) {
            if value.as_ref() != Some(bytes) {
                if let Some(version) = self.newest_version_with(key, since, bytes).await? {
                    return Ok(version);
                }
            }
        }
        if version > 0 {
            // A write compares with the cell, which a row not written since the
            // open does not have.
            self.seed_version(RecordKey::from_slice(key), version).await;
        }
        Ok(version)
    }

    /// The newest version of `key` above `since` with these bytes. Walks back
    /// from the newest one: it reads what was written since, and no other row.
    async fn newest_version_with(
        &self,
        key: &[u8],
        since: u64,
        bytes: &Bytes,
    ) -> DbResult<Option<u64>> {
        // Before the log, for the reason in `history_of`.
        let undrained = self
            .inner
            .overlay
            .versions_of(key)
            .into_iter()
            .rev()
            .take_while(|(version, _)| *version > since)
            .find(|(_, value)| value == bytes)
            .map(|(version, _)| version);
        let above = undrained.unwrap_or(since).saturating_add(1);
        if since == u64::MAX && undrained.is_none() {
            return Ok(None);
        }
        let mut upper = u64::MAX;
        let mut batch_size = WALK_BACK_BATCH;
        loop {
            let mut newer = self.inner.history.iter_range_stream_reverse(
                Some(encode_version_key(key, above)),
                Some(encode_version_key(key, upper)),
                batch_size,
            );
            let mut oldest = None;
            while let Some(batch) = newer.next().await {
                for (physical, value) in batch? {
                    if let Some((original, version)) = decode_version_key(&physical) {
                        if original != key {
                            continue;
                        }
                        oldest = Some(oldest.map_or(version, |old: u64| old.min(version)));
                        if value.as_ref() == bytes.as_ref() {
                            return Ok(Some(version));
                        }
                    }
                }
                if oldest.is_some() && batch_size < WALK_BACK_MAX_BATCH {
                    break;
                }
            }
            if batch_size == WALK_BACK_MAX_BATCH {
                break;
            }
            let Some(oldest) = oldest else {
                break;
            };
            if oldest <= above {
                break;
            }
            // The range bounds are inclusive; continue strictly below the
            // oldest version returned to avoid rereading that page boundary.
            upper = oldest.saturating_sub(1);
            if batch_size < WALK_BACK_MAX_BATCH {
                batch_size = (batch_size * 2).min(WALK_BACK_MAX_BATCH);
            }
        }
        Ok(undrained)
    }
}

/// Read timelines in input order, including duplicate keys. Each sorted,
/// bounded-size group uses one inclusive archive range; gaps between keys
/// can still contain arbitrarily many unrelated records. On a scan error,
/// retry each original key sequentially to select the first per-key error.
pub(super) async fn history_of_many(
    mvcc: &MvccStore,
    keys: &[&[u8]],
) -> DbResult<Vec<Vec<VersionEntry>>> {
    let mut overlay: TFxMap<&[u8], Vec<(u64, Bytes)>> = TFxMap::default();
    for &key in keys {
        overlay
            .entry(key)
            .or_insert_with(|| mvcc.inner.overlay.versions_of(key));
    }
    let mut groups: TFxMap<&[u8], Vec<(u64, Bytes)>> =
        overlay.keys().map(|&key| (key, Vec::new())).collect();
    let mut sorted: Vec<&[u8]> = groups.keys().copied().collect();
    sorted.sort_by_key(|key| encode_version_key(key, 0));
    for chunk in sorted.chunks(HISTORY_SCAN_BATCH) {
        let chunk_keys: TFxSet<&[u8]> = chunk.iter().copied().collect();
        let lo = encode_version_key(chunk[0], 0);
        let hi = chunk
            .iter()
            .map(|key| encode_version_key(key, u64::MAX))
            .max()
            .expect("nonempty chunk");
        let stream = mvcc
            .inner
            .history
            .iter_range_stream(Some(lo), Some(hi), HISTORY_SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            let batch = match batch {
                Ok(batch) => batch,
                Err(_) => {
                    let mut timelines = Vec::with_capacity(keys.len());
                    for key in keys {
                        timelines.push(mvcc.history_of(key).await?);
                    }
                    return Ok(timelines);
                }
            };
            for (physical, value) in batch {
                if let Some((original, version)) = decode_version_key(&physical) {
                    if chunk_keys.contains(original) {
                        if let Some(entries) = groups.get_mut(original) {
                            entries.push((version, value));
                        }
                    }
                }
            }
        }
    }
    for (key, entries) in overlay {
        groups
            .get_mut(key)
            .expect("overlay key is indexed")
            .extend(entries);
    }
    // Archive entries precede overlay entries in history_of's stable sort.
    // Both copies have the same value, including tombstones.
    for entries in groups.values_mut() {
        entries.sort_by_key(|(version, _)| *version);
        entries.dedup_by_key(|(version, _)| *version);
    }
    let mut versions: Vec<u64> = groups
        .values()
        .flat_map(|entries| entries.iter().map(|(v, _)| *v))
        .collect();
    versions.sort_unstable();
    versions.dedup();
    let mut stamps: TFxMap<u64, Option<u64>> = versions
        .iter()
        .map(|&v| {
            (
                v,
                mvcc.inner.pending_ts.get_sync(&v).map(|entry| *entry.get()),
            )
        })
        .collect();
    let misses: Vec<u64> = versions
        .into_iter()
        .filter(|v| stamps[v].is_none())
        .collect();
    for chunk in misses.chunks(HISTORY_SCAN_BATCH) {
        let ts_keys = chunk.iter().map(|&v| ts_key(v).into()).collect();
        match mvcc.inner.history.get_many(ts_keys).await {
            Ok(values) => {
                for (&version, value) in chunk.iter().zip(values) {
                    let ts = value.and_then(|value| decode_commit_time(&value));
                    stamps.insert(version, ts);
                }
            }
            Err(error) => {
                log::warn!("batch timestamp lookup failed: {error}; retrying individually");
                for &version in chunk {
                    stamps.insert(version, mvcc.try_lookup_ts(version).await?);
                }
            }
        }
    }
    Ok(keys
        .iter()
        .map(|key| {
            groups[key]
                .iter()
                .map(|(version, value)| VersionEntry {
                    version: *version,
                    value: value.clone(),
                    ts_millis: stamps[version],
                })
                .collect()
        })
        .collect())
}

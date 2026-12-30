//! The "value - row" pairs of every index, compared with the rows. What the
//! rows ask for is looked up entry by entry; what an index holds beyond that
//! is surplus. Memory is bounded by one batch of rows (a vector index also
//! lists the ids its graph already holds).

use bytes::Bytes;
use futures::StreamExt;
use shamir_collections::{TFxMap, TFxSet};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::RecordKey;
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::diagnostics::doctor::{Index2Health, IndexHealth};
use crate::table_manager::TableManager;
use shamir_index::backend::IndexBackend;
use shamir_index::base_index::index_definition::IndexDefinition;
use shamir_index::base_index::index_keys::{
    build_index_key_from_record, build_posting_key, is_digest_form,
};
use shamir_index::base_index::sorted_index_manager::SortedIndexDefinition;
use shamir_index::kind::IndexKind;
use shamir_index::model::identity::identity_bytes::encode_unique_posting_value;
use shamir_index::posting_layout::{type_tag, PostingKeyRef};
use shamir_index::state::IndexState;
use shamir_index::vector::vector_backend::VectorBackend;
use shamir_index::write_ops::IndexWriteOp;

/// What the rows ask of one index and what the store answered.
#[derive(Default)]
struct Tally {
    present: u64,
    missing: u64,
    wrong: u64,
}

struct Wanted {
    index: usize,
    key: RecordKey,
    value: Bytes,
    /// A covering value starts with the row version, which may lag.
    skip: usize,
}

enum Target {
    Regular(IndexDefinition),
    Unique(IndexDefinition),
    Sorted(SortedIndexDefinition),
    Postings {
        id: u32,
        tag: u8,
        backend: std::sync::Arc<dyn IndexBackend>,
    },
    Vectors {
        backend: std::sync::Arc<dyn IndexBackend>,
        /// Ids the graph holds and no row has claimed yet.
        unclaimed: TFxSet<RecordId>,
    },
}

/// Where the outcome of a target goes.
#[derive(Clone, Copy)]
enum Slot {
    Regular(usize),
    Unique(usize),
    Sorted(usize),
    Index2(usize),
}

fn matches_stored(stored: &[u8], wanted: &[u8], skip: usize) -> bool {
    if wanted.len() < skip || skip == 0 {
        return stored == wanted;
    }
    stored.len() >= skip && stored[skip..] == wanted[skip..]
}

fn postings_of(ops: Vec<IndexWriteOp>) -> impl Iterator<Item = (Bytes, Bytes)> {
    ops.into_iter().filter_map(|op| match op {
        IndexWriteOp::SetPosting { key, value, .. } => Some((key, value)),
        _ => None,
    })
}

fn is_posting_of(key: &[u8], id: u32, tag: u8) -> Option<RecordId> {
    PostingKeyRef::decode(key)
        .filter(|posting| posting.index_id == id && posting.type_tag == tag)
        .map(|posting| posting.record_id_owned())
}

impl TableManager {
    /// Compare the pairs of every `Ready` index and write what differs into
    /// its health entry.
    pub(super) async fn check_index_pairs(
        &self,
        regular: &mut [IndexHealth],
        unique: &mut [IndexHealth],
        sorted: &mut [IndexHealth],
        index2: &mut [Index2Health],
    ) -> DbResult<()> {
        let mut targets: Vec<(Slot, Target)> = Vec::new();
        for def in self.index_manager_ref().iter_indexes() {
            if let Some(at) = ready_at(regular, def.name_interned) {
                targets.push((Slot::Regular(at), Target::Regular(def)));
            }
        }
        for def in self.index_manager_ref().iter_unique_indexes() {
            if let Some(at) = ready_at(unique, def.name_interned) {
                targets.push((Slot::Unique(at), Target::Unique(def)));
            }
        }
        for def in self.sorted_indexes().iter_indexes() {
            if let Some(at) = ready_at(sorted, def.name_interned) {
                targets.push((Slot::Sorted(at), Target::Sorted(def)));
            }
        }
        for (at, health) in index2.iter().enumerate() {
            if health.state == IndexState::Ready {
                if let Some(target) = self.index2_target(health.id).await {
                    targets.push((Slot::Index2(at), target));
                }
            }
        }
        if targets.is_empty() {
            return Ok(());
        }

        let mut tallies: Vec<Tally> = targets.iter().map(|_| Tally::default()).collect();
        let mut broken: TFxMap<usize, String> = TFxMap::default();
        let stream = self.applied_record_stream(FULL_SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            let mut wanted: Vec<Wanted> = Vec::new();
            for (rid, cow) in batch? {
                let row = cow.into_inner()?;
                for (index, (_, target)) in targets.iter_mut().enumerate() {
                    match self.wanted(target, &rid, &row).await {
                        Ok(pairs) => {
                            wanted.extend(pairs.into_iter().map(|(key, value, skip)| Wanted {
                                index,
                                key: key.into(),
                                value,
                                skip,
                            }))
                        }
                        Err(error) => {
                            broken.entry(index).or_insert_with(|| error.to_string());
                        }
                    }
                    if let Target::Vectors { backend, unclaimed } = target {
                        if backend.staged_vector(rid, &row).await.is_some() {
                            if unclaimed.remove(&rid) {
                                tallies[index].present += 1;
                            } else {
                                tallies[index].missing += 1;
                            }
                        }
                    }
                }
            }
            let keys = wanted.iter().map(|entry| entry.key.clone()).collect();
            let stored = self.info_store.get_many(keys).await?;
            for (entry, stored) in wanted.iter().zip(stored) {
                let tally = &mut tallies[entry.index];
                match stored {
                    None => tally.missing += 1,
                    Some(value) if matches_stored(&value, &entry.value, entry.skip) => {
                        tally.present += 1
                    }
                    Some(_) => tally.wrong += 1,
                }
            }
        }

        for (index, (slot, target)) in targets.iter().enumerate() {
            let tally = &tallies[index];
            let actual = match (slot, target) {
                (Slot::Regular(at), _) => regular[*at].actual_entries,
                (Slot::Unique(at), _) => unique[*at].actual_entries,
                (Slot::Sorted(at), _) => sorted[*at].actual_entries,
                (_, Target::Postings { id, tag, .. }) => self.count_postings(*id, *tag).await?,
                _ => 0,
            };
            let surplus = match target {
                Target::Vectors { unclaimed, .. } => unclaimed.len() as u64,
                _ => actual.saturating_sub(tally.present + tally.wrong),
            };
            let problem = if let Some(error) = broken.get(&index) {
                Some(format!("the rows cannot be compared: {error}"))
            } else if tally.missing + tally.wrong + surplus > 0 {
                Some(format!(
                    "entries differ from the rows: {} missing, {} wrong, {surplus} surplus; \
                     run doctor::repair()",
                    tally.missing, tally.wrong
                ))
            } else {
                None
            };
            let Some(problem) = problem else { continue };
            match *slot {
                Slot::Regular(at) => regular[at].message = Some(problem),
                Slot::Unique(at) => unique[at].message = Some(problem),
                Slot::Sorted(at) => sorted[at].message = Some(problem),
                Slot::Index2(at) => {
                    let health = &mut index2[at];
                    health.healthy = false;
                    health.message = Some(format!("index2 backend '{}': {problem}", health.name));
                }
            }
        }
        Ok(())
    }

    /// Set the missing and wrong entries of every `Ready` index2 backend and
    /// remove the surplus ones. The caller holds writers out; the other index
    /// families are rebuilt instead.
    pub(super) async fn reconcile_index2(&self) -> DbResult<()> {
        for desc in self.index2_registry().all_descriptors().await {
            if desc.state != IndexState::Ready {
                continue;
            }
            match self.index2_target(desc.id).await {
                Some(Target::Postings { id, tag, backend }) => {
                    self.reconcile_postings(id, tag, backend.as_ref()).await?
                }
                Some(Target::Vectors { backend, unclaimed }) => {
                    self.reconcile_vectors(backend.as_ref(), unclaimed).await?
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn index2_target(&self, id: u32) -> Option<Target> {
        let backend = self.index2_registry().get_by_id(id).await?;
        let tag = match backend.descriptor().kind {
            IndexKind::Fts { .. } => type_tag::FTS_V2,
            IndexKind::Functional(_) => type_tag::FUNCTIONAL_V2,
            IndexKind::Vector(_) => {
                let ids = backend
                    .as_any()
                    .downcast_ref::<VectorBackend>()?
                    .adapter_arc()
                    .live_ids()?;
                return Some(Target::Vectors {
                    unclaimed: ids.into_iter().collect(),
                    backend,
                });
            }
            IndexKind::Btree { .. } => return None,
        };
        Some(Target::Postings { id, tag, backend })
    }

    /// The `(key, value, skip)` entries one row asks of one index.
    async fn wanted(
        &self,
        target: &Target,
        rid: &RecordId,
        row: &InnerValue,
    ) -> DbResult<Vec<(Bytes, Bytes, usize)>> {
        Ok(match target {
            Target::Regular(def) => {
                build_index_key_from_record(false, def.name_interned, row, &def.paths)
                    .map(|(key, canonical)| {
                        let key = build_posting_key(&key.to_bytes(), rid);
                        let value = if is_digest_form(&canonical) {
                            Bytes::from(canonical)
                        } else {
                            Bytes::new()
                        };
                        (key, value, 0)
                    })
                    .into_iter()
                    .collect()
            }
            Target::Unique(def) => {
                build_index_key_from_record(true, def.name_interned, row, &def.paths)
                    .map(|(key, canonical)| {
                        let tail = is_digest_form(&canonical).then_some(canonical.as_slice());
                        let value = Bytes::from(encode_unique_posting_value(rid, tail));
                        (key.to_bytes(), value, 0)
                    })
                    .into_iter()
                    .collect()
            }
            Target::Sorted(def) => self
                .sorted_indexes()
                .plan_record_created(rid, row, 0)?
                .into_iter()
                .filter_map(|op| match op {
                    IndexWriteOp::SetPosting {
                        key,
                        value,
                        provenance,
                    } if provenance.name_interned == def.name_interned => {
                        let skip = if value.is_empty() { 0 } else { 8 };
                        Some((key, value, skip))
                    }
                    _ => None,
                })
                .collect(),
            Target::Postings { backend, .. } => {
                let ops = backend
                    .plan_insert(*rid, row)
                    .await
                    .map_err(DbError::from)?;
                postings_of(ops)
                    .map(|(key, value)| (key, value, 0))
                    .collect()
            }
            // Planning an insert would write into the live graph.
            Target::Vectors { .. } => Vec::new(),
        })
    }

    async fn count_postings(&self, id: u32, tag: u8) -> DbResult<u64> {
        let mut count = 0;
        let mut stream = self
            .info_store
            .scan_prefix_stream(Bytes::copy_from_slice(&id.to_le_bytes()), FULL_SCAN_BATCH);
        while let Some(batch) = stream.next().await {
            count += batch?
                .iter()
                .filter(|(key, _)| is_posting_of(key.as_ref(), id, tag).is_some())
                .count() as u64;
        }
        Ok(count)
    }

    async fn reconcile_postings(
        &self,
        id: u32,
        tag: u8,
        backend: &dyn IndexBackend,
    ) -> DbResult<()> {
        let stream = self.backfill_record_stream(FULL_SCAN_BATCH, None);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            let mut pairs: Vec<(Bytes, Bytes)> = Vec::new();
            for (rid, cow) in batch? {
                let row = cow.into_inner()?;
                let ops = backend.plan_insert(rid, &row).await?;
                pairs.extend(postings_of(ops));
            }
            let keys = pairs.iter().map(|(key, _)| key.clone().into()).collect();
            let stored = self.info_store.get_many(keys).await?;
            let writes: Vec<(RecordKey, Bytes)> = pairs
                .into_iter()
                .zip(stored)
                .filter(|((_, wanted), stored)| stored.as_ref() != Some(wanted))
                .map(|((key, value), _)| (key.into(), value))
                .collect();
            if !writes.is_empty() {
                self.info_store.set_many(writes).await?;
            }
        }

        let mut stream = self
            .info_store
            .scan_prefix_stream(Bytes::copy_from_slice(&id.to_le_bytes()), FULL_SCAN_BATCH);
        while let Some(batch) = stream.next().await {
            let entries: Vec<(RecordKey, RecordId)> = batch?
                .into_iter()
                .filter_map(|(key, _)| {
                    let rid = is_posting_of(key.as_ref(), id, tag)?;
                    Some((key, rid))
                })
                .collect();
            let ids: Vec<RecordId> = entries.iter().map(|(_, rid)| *rid).collect();
            let rows = self.get_many_applied(&ids).await?;
            let mut surplus: Vec<RecordKey> = Vec::new();
            for ((key, rid), row) in entries.into_iter().zip(rows) {
                let held = match row {
                    Some(row) => postings_of(backend.plan_insert(rid, &row).await?)
                        .any(|(wanted, _)| wanted.as_ref() == key.as_ref()),
                    None => false,
                };
                if !held {
                    surplus.push(key);
                }
            }
            if !surplus.is_empty() {
                self.info_store.remove_many(surplus).await?;
            }
        }
        Ok(())
    }

    async fn reconcile_vectors(
        &self,
        backend: &dyn IndexBackend,
        mut unclaimed: TFxSet<RecordId>,
    ) -> DbResult<()> {
        let mut changed = false;
        let stream = self.backfill_record_stream(FULL_SCAN_BATCH, None);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            for (rid, cow) in batch? {
                let row = cow.into_inner()?;
                if backend.staged_vector(rid, &row).await.is_some() && !unclaimed.remove(&rid) {
                    backend.plan_insert(rid, &row).await?;
                    changed = true;
                }
            }
        }
        if !unclaimed.is_empty() {
            let surplus: Vec<RecordId> = unclaimed.into_iter().collect();
            backend.apply_staged_vector_deletes(&surplus).await?;
            changed = true;
        }
        // A stored snapshot would bring the old graph back on the next open.
        if changed {
            backend.drop_all().await?;
        }
        Ok(())
    }
}

/// The position of the `Ready` index `name_interned` in a report section.
fn ready_at(section: &[IndexHealth], name_interned: u64) -> Option<usize> {
    section
        .iter()
        .position(|h| h.name_interned == name_interned && h.state == IndexState::Ready)
}

//! Undo record of the index changes a commit writes ahead of its WAL fsync.
//!
//! Index entries and vector delta chunks reach a table's info store before the
//! commit's WAL frame is on disk, so a power cut can keep them and lose the
//! commit. The record sits in the same store, is written no later than the
//! changes, and says how to take them back at the reopen. A version is lost
//! when the WAL holds no frame for it and it is above the floor: the floor is
//! stored before a WAL segment may be truncated.

use std::sync::Arc;

use bytes::Bytes;
use futures::StreamExt;
use shamir_collections::{TFxMap, TFxSet};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tx::IndexWriteOp;
use shamir_types::types::record_id::RecordId;

use crate::meta::recovery_marker::{encode_marker, load_u64};
use crate::meta::MetaKey;

/// Key prefix of the records; the version follows, big-endian.
const PREFIX: &[u8] = b"__index_undo__";
/// Key prefix, in the repository's transaction store, of the tables that may
/// hold records; the table name follows. An open visits only these.
const TABLE_PREFIX: &[u8] = b"__index_undo_table__";
const FORMAT: u8 = 1;
const SCAN_BATCH: usize = 256;

#[derive(Debug, Default)]
struct Record {
    changes: Vec<Change>,
    /// Rows whose vector this commit wrote or removed.
    vector_rows: Vec<RecordId>,
}

#[derive(Debug)]
struct Change {
    key: Bytes,
    written: Option<Bytes>,
    previous: Option<Bytes>,
}

/// Rows of a lost commit whose vectors must be taken from the table again.
#[derive(Debug)]
pub struct LostVectors {
    pub version: u64,
    pub rows: Vec<RecordId>,
}

/// What [`settle_index_undo`] found in one store.
#[derive(Debug, Default)]
pub struct IndexUndoOutcome {
    /// Something of a lost commit was found: make the store durable.
    pub undone: bool,
    /// Their records stay until [`discard_index_undo`].
    pub vectors: Vec<LostVectors>,
}

/// The batch entry that records `ops` of `version`, to be written no later than
/// them. `None` if nothing changes or an earlier attempt recorded it already.
/// Call it while the locks that keep other commits off these keys are held.
pub async fn index_undo_op(
    store: &Arc<dyn Store>,
    version: u64,
    ops: &[IndexWriteOp],
) -> DbResult<Option<KvOp>> {
    let mut seen: TFxMap<Bytes, usize> = TFxMap::default();
    let mut changes: Vec<Change> = Vec::with_capacity(ops.len());
    for op in ops {
        let (key, written) = match op {
            IndexWriteOp::SetPosting { key, value, .. } => (key, Some(value.clone())),
            IndexWriteOp::RemovePosting { key, .. } => (key, None),
            IndexWriteOp::BumpFtsStats { .. } => continue,
        };
        if let Some(&at) = seen.get(key) {
            changes[at].written = written;
            continue;
        }
        seen.insert(key.clone(), changes.len());
        changes.push(Change {
            key: key.clone(),
            written,
            previous: None,
        });
    }
    // One read for all: a trip to the store per posting doubled the commit
    // time. Every key is read, since a staged posting may be in the store
    // already, put there by a commit that came after this one was planned.
    let mut keys = Vec::with_capacity(changes.len() + 1);
    keys.push(record_key(version));
    keys.extend(changes.iter().map(|c| RecordKey::from(c.key.clone())));
    let mut stored = store.get_many(keys).await?.into_iter();
    // The vector rows of the commit may be on record already.
    let mut record = match stored.next().flatten() {
        Some(bytes) => decode(&bytes)?,
        None => Record::default(),
    };
    if !record.changes.is_empty() {
        return Ok(None);
    }
    for (change, previous) in changes.iter_mut().zip(stored) {
        change.previous = previous;
    }
    changes.retain(|change| change.written != change.previous);
    if changes.is_empty() {
        return Ok(None);
    }
    record.changes = changes;
    Ok(Some(KvOp::Set(record_key(version), encode(&record))))
}

/// Add the rows whose vectors `version` is about to write.
pub async fn record_vector_rows(
    store: &Arc<dyn Store>,
    version: u64,
    rows: impl IntoIterator<Item = RecordId>,
) -> DbResult<()> {
    let mut record = match read(store, record_key(version)).await? {
        Some(bytes) => decode(&bytes)?,
        None => Record::default(),
    };
    let mut known: TFxSet<RecordId> = record.vector_rows.iter().copied().collect();
    for row in rows {
        if known.insert(row) {
            record.vector_rows.push(row);
        }
    }
    // `transact` writes through a buffering wrapper: the record must reach the
    // backend's journal before the chunk does.
    store
        .transact(vec![KvOp::Set(record_key(version), encode(&record))])
        .await
}

pub async fn discard_index_undo(store: &Arc<dyn Store>, version: u64) -> DbResult<()> {
    discard_index_undo_all(store, &[version]).await
}

pub async fn discard_index_undo_all(store: &Arc<dyn Store>, versions: &[u64]) -> DbResult<()> {
    let ops = versions.iter().map(|v| KvOp::Remove(record_key(*v)));
    store.transact(ops.collect()).await
}

/// Take back the posting changes of every lost version, newest first, and drop
/// the records. One batch per record, so a repeat after a crash is safe.
pub async fn settle_index_undo(
    store: &Arc<dyn Store>,
    lost: &(dyn Fn(u64) -> bool + Send + Sync),
) -> DbResult<IndexUndoOutcome> {
    let mut records: Vec<(u64, Bytes)> = Vec::new();
    let mut stream = store.scan_prefix_stream(Bytes::from_static(PREFIX), SCAN_BATCH);
    while let Some(batch) = stream.next().await {
        for (key, bytes) in batch? {
            let version = key
                .as_slice()
                .strip_prefix(PREFIX)
                .and_then(|rest| <[u8; 8]>::try_from(rest).ok())
                .ok_or_else(corrupt)?;
            records.push((u64::from_be_bytes(version), bytes));
        }
    }
    drop(stream);
    records.sort_unstable_by_key(|(version, _)| std::cmp::Reverse(*version));

    let mut outcome = IndexUndoOutcome::default();
    for (version, bytes) in records {
        if !lost(version) {
            discard_index_undo(store, version).await?;
            continue;
        }
        outcome.undone = true;
        let record = decode(&bytes)?;
        let mut batch = Vec::with_capacity(record.changes.len() + 1);
        for change in record.changes {
            let key = RecordKey::from(change.key);
            // Changed again since: not this commit's to take back.
            if read(store, key.clone()).await? != change.written {
                continue;
            }
            batch.push(match change.previous {
                Some(previous) => KvOp::Set(key, previous),
                None => KvOp::Remove(key),
            });
        }
        if record.vector_rows.is_empty() {
            batch.push(KvOp::Remove(record_key(version)));
        } else {
            let rows = record.vector_rows;
            let left = Record {
                changes: Vec::new(),
                vector_rows: rows.clone(),
            };
            batch.push(KvOp::Set(record_key(version), encode(&left)));
            outcome.vectors.push(LostVectors { version, rows });
        }
        store.transact(batch).await?;
    }
    Ok(outcome)
}

/// Name `table` as one that may hold records. Call it before its first record.
pub async fn add_index_undo_table(info_store: &Arc<dyn Store>, table: &str) -> DbResult<()> {
    info_store
        .transact(vec![KvOp::Set(table_key(table), Bytes::new())])
        .await
}

pub async fn index_undo_tables(info_store: &Arc<dyn Store>) -> DbResult<Vec<String>> {
    let mut tables = Vec::new();
    let mut stream = info_store.scan_prefix_stream(Bytes::from_static(TABLE_PREFIX), SCAN_BATCH);
    while let Some(batch) = stream.next().await {
        for (key, _) in batch? {
            let name = key
                .as_slice()
                .strip_prefix(TABLE_PREFIX)
                .and_then(|name| std::str::from_utf8(name).ok())
                .ok_or_else(corrupt)?;
            tables.push(name.to_string());
        }
    }
    Ok(tables)
}

/// Only for tables that hold no record and get none meanwhile.
pub async fn forget_index_undo_tables(
    info_store: &Arc<dyn Store>,
    tables: &[String],
) -> DbResult<()> {
    if tables.is_empty() {
        return Ok(());
    }
    let ops = tables.iter().map(|name| KvOp::Remove(table_key(name)));
    info_store.transact(ops.collect()).await
}

/// Highest version whose records need no WAL frame any more.
pub async fn load_index_undo_floor(info_store: &Arc<dyn Store>) -> DbResult<u64> {
    Ok(load_u64(info_store, MetaKey::IndexUndoFloor)
        .await?
        .unwrap_or(0))
}

pub async fn save_index_undo_floor(info_store: &Arc<dyn Store>, version: u64) -> DbResult<()> {
    let key = MetaKey::IndexUndoFloor.as_record_id();
    // Written through, so the backend barrier before a truncation covers it.
    info_store
        .transact(vec![KvOp::Set(
            RecordKey::from_slice(key.as_bytes()),
            encode_marker(version)?,
        )])
        .await
}

fn record_key(version: u64) -> RecordKey {
    let mut key = Vec::with_capacity(PREFIX.len() + 8);
    key.extend_from_slice(PREFIX);
    key.extend_from_slice(&version.to_be_bytes());
    RecordKey::from(Bytes::from(key))
}

fn table_key(table: &str) -> RecordKey {
    let mut key = TABLE_PREFIX.to_vec();
    key.extend_from_slice(table.as_bytes());
    RecordKey::from(Bytes::from(key))
}

async fn read(store: &Arc<dyn Store>, key: RecordKey) -> DbResult<Option<Bytes>> {
    match store.get(key).await {
        Ok(value) => Ok(Some(value)),
        Err(DbError::NotFound(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

fn corrupt() -> DbError {
    DbError::Codec("index undo record is corrupt".into())
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn put_value(out: &mut Vec<u8>, value: &Option<Bytes>) {
    match value {
        Some(value) => {
            out.push(1);
            put_bytes(out, value);
        }
        None => out.push(0),
    }
}

fn encode(record: &Record) -> Bytes {
    let mut out = vec![FORMAT];
    out.extend_from_slice(&(record.changes.len() as u32).to_le_bytes());
    for change in &record.changes {
        put_bytes(&mut out, &change.key);
        put_value(&mut out, &change.written);
        put_value(&mut out, &change.previous);
    }
    out.extend_from_slice(&(record.vector_rows.len() as u32).to_le_bytes());
    for row in &record.vector_rows {
        out.extend_from_slice(&row.0);
    }
    Bytes::from(out)
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> DbResult<&'a [u8]> {
    if input.len() < len {
        return Err(corrupt());
    }
    let (head, rest) = input.split_at(len);
    *input = rest;
    Ok(head)
}

fn take_len(input: &mut &[u8]) -> DbResult<usize> {
    let bytes: [u8; 4] = take(input, 4)?.try_into().map_err(|_| corrupt())?;
    Ok(u32::from_le_bytes(bytes) as usize)
}

fn take_bytes(input: &mut &[u8]) -> DbResult<Bytes> {
    let len = take_len(input)?;
    Ok(Bytes::copy_from_slice(take(input, len)?))
}

fn take_value(input: &mut &[u8]) -> DbResult<Option<Bytes>> {
    match take(input, 1)?[0] {
        0 => Ok(None),
        1 => take_bytes(input).map(Some),
        _ => Err(corrupt()),
    }
}

fn decode(bytes: &[u8]) -> DbResult<Record> {
    let mut input = bytes;
    if take(&mut input, 1)?[0] != FORMAT {
        return Err(corrupt());
    }
    let mut record = Record::default();
    for _ in 0..take_len(&mut input)? {
        record.changes.push(Change {
            key: take_bytes(&mut input)?,
            written: take_value(&mut input)?,
            previous: take_value(&mut input)?,
        });
    }
    for _ in 0..take_len(&mut input)? {
        let row: [u8; 16] = take(&mut input, 16)?.try_into().map_err(|_| corrupt())?;
        record.vector_rows.push(RecordId(row));
    }
    Ok(record)
}

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Error, Result};
use shamir_sync::replication_seed::{decode_canonical, encode_canonical, PortableItem};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

type Entry = (Vec<u8>, Vec<u8>);
const ROW_LIMIT: usize = 1024 * 1024;
const RUN_LIMIT: usize = 4 * 1024 * 1024;

/// Records per export chunk: contiguous runs of the one-snapshot cursor are
/// sorted by bounded workers and merged in raw-key order afterwards. There
/// is no tunables mechanism covering the export worker count, so the
/// parallelism is fixed constants (repository policy; see task #2201).
pub(super) const RECORDS_CHUNK_RECORDS: usize = 8_192;
pub(super) const RECORDS_CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// A chunk worker may run ahead of the ordered collector by at most this
/// many chunks (bounded run-ahead, bounded memory).
pub(super) const RUN_AHEAD_CHUNKS: usize = 3;

/// Bounded binary-carry merge sort. At most 40 live runs (1 TiB ceiling),
/// two merge heads, and a 4 MiB input run; never a whole-table collection.
pub(super) struct Sorter {
    root: PathBuf,
    runs: Vec<Option<PathBuf>>,
    pending: Vec<Entry>,
    bytes: usize,
    total: u64,
    serial: u64,
}

impl Sorter {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            runs: Vec::new(),
            pending: Vec::new(),
            bytes: 0,
            total: 0,
            serial: 0,
        }
    }

    pub(super) async fn push(
        &mut self,
        key: Vec<u8>,
        item: &PortableItem,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let bytes = encode_canonical(item)?;
        if key.len() + bytes.len() > ROW_LIMIT {
            bail!("logical-export scoped row exceeds 1 MiB");
        }
        self.total += (key.len() + bytes.len() + 8) as u64;
        if self.total > 1024 * 1024 * 1024 * 1024 {
            bail!("logical-export sort exceeds 1 TiB");
        }
        self.bytes += key.len() + bytes.len() + std::mem::size_of::<Entry>();
        self.pending.push((key, bytes));
        if self.bytes >= RUN_LIMIT {
            self.flush(cancel).await?;
        }
        Ok(())
    }

    fn name(&mut self) -> PathBuf {
        self.serial += 1;
        self.root.join(format!("run-{}", self.serial))
    }

    async fn flush(&mut self, cancel: &CancellationToken) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.pending.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        if self.pending.windows(2).any(|p| p[0].0 == p[1].0) {
            bail!("duplicate raw record key");
        }
        let mut path = self.name();
        let mut file = File::create(&path)?;
        for entry in self.pending.drain(..) {
            checkpoint(cancel).await?;
            write_entry(&mut file, &entry)?;
        }
        drop(file);
        self.bytes = 0;
        let mut level = 0;
        loop {
            if level >= 40 {
                bail!("logical-export sort run limit exceeded");
            }
            if self.runs.len() <= level {
                self.runs.push(None);
            }
            let Some(previous) = self.runs[level].take() else {
                self.runs[level] = Some(path);
                break;
            };
            let next = self.name();
            merge(&previous, &path, &next, cancel).await?;
            fs::remove_file(previous)?;
            fs::remove_file(path)?;
            path = next;
            level += 1;
        }
        Ok(())
    }

    pub(super) async fn finish(mut self, cancel: &CancellationToken) -> Result<Option<File>> {
        self.flush(cancel).await?;
        let mut final_path: Option<PathBuf> = None;
        for level in 0..self.runs.len() {
            if let Some(path) = self.runs[level].take() {
                final_path = Some(if let Some(previous) = final_path {
                    let next = self.name();
                    merge(&previous, &path, &next, cancel).await?;
                    fs::remove_file(previous)?;
                    fs::remove_file(path)?;
                    next
                } else {
                    path
                });
            }
        }
        final_path.map(File::open).transpose().map_err(Into::into)
    }
}

pub(super) async fn checkpoint(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        bail!("logical-export cancelled");
    }
    tokio::task::yield_now().await;
    if cancel.is_cancelled() {
        bail!("logical-export cancelled");
    }
    Ok(())
}

fn write_entry(file: &mut File, entry: &Entry) -> Result<()> {
    file.write_all(&u32::try_from(entry.0.len())?.to_be_bytes())?;
    file.write_all(&u32::try_from(entry.1.len())?.to_be_bytes())?;
    file.write_all(&entry.0)?;
    file.write_all(&entry.1)?;
    Ok(())
}

fn read_entry(file: &mut File) -> Result<Option<Entry>> {
    let mut lengths = [0; 8];
    if file.read(&mut lengths[..1])? == 0 {
        return Ok(None);
    }
    file.read_exact(&mut lengths[1..])?;
    let key_len = u32::from_be_bytes(lengths[..4].try_into()?) as usize;
    let value_len = u32::from_be_bytes(lengths[4..].try_into()?) as usize;
    if key_len.saturating_add(value_len) > ROW_LIMIT {
        bail!("sort entry exceeds scoped row limit");
    }
    let mut key = vec![0; key_len];
    let mut value = vec![0; value_len];
    file.read_exact(&mut key)?;
    file.read_exact(&mut value)?;
    Ok(Some((key, value)))
}

pub(super) fn next_item(file: &mut File) -> Result<Option<PortableItem>> {
    read_entry(file)?
        .map(|(_, bytes)| decode_canonical(&bytes).map_err(Into::into))
        .transpose()
}

async fn merge(left: &Path, right: &Path, output: &Path, cancel: &CancellationToken) -> Result<()> {
    merge_files(File::open(left)?, File::open(right)?, output, cancel).await
}

/// File-handle-bounded merge of two sorted spill runs into `output`. Exactly
/// three handles are open at once (both inputs plus the output) and all are
/// closed before returning, so a failed merge never leaks a handle. A
/// duplicate raw key across the two runs is refused, exactly like the spill
/// sorter refuses duplicates inside one run.
async fn merge_files(
    mut left: File,
    mut right: File,
    output: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut output = File::create(output)?;
    let mut a = read_entry(&mut left)?;
    let mut b = read_entry(&mut right)?;
    while a.is_some() || b.is_some() {
        checkpoint(cancel).await?;
        if let (Some(a), Some(b)) = (&a, &b) {
            if a.0 == b.0 {
                bail!("duplicate raw record key");
            }
        }
        let take_left = match (&a, &b) {
            (Some(a), Some(b)) => a.0 < b.0,
            (Some(_), None) => true,
            _ => false,
        };
        if take_left {
            write_entry(&mut output, a.as_ref().expect("left head present"))?;
            a = read_entry(&mut left)?;
        } else {
            write_entry(&mut output, b.as_ref().expect("right head present"))?;
            b = read_entry(&mut right)?;
        }
    }
    drop(output);
    drop(left);
    drop(right);
    Ok(())
}

/// One sorted chunk: the spill file plus the tempdir that keeps its runs on
/// disk until the ordered merge has consumed it.
pub(super) struct SortedChunk {
    dir: tempfile::TempDir,
    file: Option<File>,
}

/// Spawn one bounded chunk-sort worker: it spills the chunk's rows through a
/// private [`Sorter`] in its own tempdir under the stage and returns the
/// sorted spill file. Rows are pre-projected by the caller; the worker does
/// the canonical encoding and the spill I/O off the export writer's task.
pub(super) fn spawn_chunk_sorter(
    stage: PathBuf,
    rows: Vec<(Vec<u8>, PortableItem)>,
    cancel: CancellationToken,
) -> JoinHandle<Result<SortedChunk>> {
    tokio::spawn(async move {
        let dir = tempfile::Builder::new()
            .prefix("chunk-sort-")
            .tempdir_in(stage)?;
        let mut sorter = Sorter::new(dir.path());
        for (key, item) in &rows {
            checkpoint(&cancel).await?;
            sorter.push(key.clone(), item, &cancel).await?;
        }
        let file = sorter.finish(&cancel).await?;
        Ok(SortedChunk { dir, file })
    })
}

/// Bounded run-ahead queue: submits chunk workers and joins the OLDEST
/// in-flight worker whenever a new submission would exceed the bound, so at
/// most `limit` workers run ahead of the ordered collector at any time.
/// Outputs are collected strictly in submission order; the first worker
/// failure (or panic) fails the queue after every remaining worker has been
/// joined, so no chunk task outlives the export attempt.
pub(super) struct ChunkQueue<T: Send + 'static> {
    limit: usize,
    inflight: VecDeque<JoinHandle<Result<T>>>,
    ready: VecDeque<T>,
    failure: Option<Error>,
}

impl<T: Send + 'static> ChunkQueue<T> {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            inflight: VecDeque::new(),
            ready: VecDeque::new(),
            failure: None,
        }
    }

    /// Submit one chunk worker, spawning it lazily: `spawn` is only invoked
    /// once a run-ahead slot is free, so live workers never exceed the limit
    /// and no spawned handle is ever dropped. When the queue is full the
    /// OLDEST worker is awaited and its completed output is returned to the
    /// caller, who must consume it before the next submission — the pool
    /// never retains a completed chunk, so at most one finished output is
    /// pending ahead of the writer at any time. A worker failure is
    /// surfaced after every remaining handle has been joined (and before the
    /// new worker is spawned, so the fresh chunk is never detached).
    pub(super) async fn submit(
        &mut self,
        spawn: impl FnOnce() -> JoinHandle<Result<T>>,
    ) -> Result<Option<T>> {
        if self.inflight.len() >= self.limit {
            self.collect_next().await;
            if let Some(error) = self.failure.take() {
                self.join_remaining().await;
                return Err(error);
            }
        }
        self.inflight.push_back(spawn());
        Ok(self.ready.pop_front())
    }

    /// Await workers in submission order, delivering each completed output
    /// exactly once. `Ok(None)` means every submitted worker has been joined
    /// and delivered. A worker failure is returned after every remaining
    /// handle has been joined (the stage discard must never race a
    /// still-running chunk task writing into the stage directory).
    pub(super) async fn pop(&mut self) -> Result<Option<T>> {
        if let Some(item) = self.ready.pop_front() {
            return Ok(Some(item));
        }
        if self.inflight.is_empty() {
            return Ok(None);
        }
        self.collect_next().await;
        if let Some(error) = self.failure.take() {
            self.join_remaining().await;
            return Err(error);
        }
        Ok(self.ready.pop_front())
    }

    /// Join every remaining in-flight worker, discarding outputs and later
    /// failures. The failure path of a consumer calls this before returning
    /// so no chunk task outlives the export attempt.
    pub(super) async fn discard(&mut self) {
        self.join_remaining().await;
    }

    async fn join_remaining(&mut self) {
        while let Some(worker) = self.inflight.pop_front() {
            let _ = worker.await;
        }
        self.ready.clear();
    }

    /// Await the oldest in-flight worker, retaining its output or recording
    /// the first failure; later failures after the first are ignored so the
    /// original error is reported.
    async fn collect_next(&mut self) {
        let worker = self
            .inflight
            .pop_front()
            .expect("in-flight chunk worker present");
        match worker.await {
            Ok(Ok(item)) => self.ready.push_back(item),
            Ok(Err(error)) => {
                self.failure.get_or_insert(error);
            }
            Err(join) => {
                let error = Error::new(join).context("logical-export chunk worker panicked");
                self.failure.get_or_insert(error);
            }
        }
    }
}

/// Progressive ordered accumulator for completed sorted chunks. Chunks are
/// absorbed one at a time, as the chunk workers finish them (in submission
/// order), into a bounded binary-carry run ladder — the same shape the spill
/// [`Sorter`] uses — so the export writer never retains more than one
/// completed chunk, at most two files are open during any single merge, and
/// the chunk files' handles and tempdirs are closed as soon as each has been
/// absorbed. The accumulated runs are strictly key-ordered with duplicates
/// refused at every merge, so `finish` yields one file whose raw-key order
/// and duplicate refusal are identical to the serial single-sorter export
/// (the source cursor order is NOT canonical, so chunks cannot simply be
/// concatenated; see `LogicalExport::records`).
pub(super) struct ChunkMerger {
    root: PathBuf,
    runs: Vec<Option<PathBuf>>,
    serial: u64,
}

impl ChunkMerger {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            runs: Vec::new(),
            serial: 0,
        }
    }

    fn name(&mut self) -> PathBuf {
        self.serial += 1;
        self.root.join(format!("chunk-run-{}", self.serial))
    }

    /// Absorb one completed chunk into the run ladder. The chunk's file is
    /// fully consumed and its tempdir dropped before this returns; on error
    /// the chunk is still dropped so its stage tempdir never leaks.
    pub(super) async fn absorb(
        &mut self,
        chunk: SortedChunk,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let SortedChunk { dir, file } = chunk;
        let result = self.absorb_file(file, cancel).await;
        drop(dir);
        result
    }

    async fn absorb_file(&mut self, file: Option<File>, cancel: &CancellationToken) -> Result<()> {
        let Some(mut current) = file else {
            return Ok(());
        };
        let mut level = 0;
        loop {
            if level >= 40 {
                bail!("logical-export chunk merge run limit exceeded");
            }
            if self.runs.len() <= level {
                self.runs.push(None);
            }
            let Some(previous) = self.runs[level].take() else {
                // Park the chunk's sorted entries as a ladder run.
                let path = self.name();
                let mut parked = File::create(&path)?;
                std::io::copy(&mut current, &mut parked)?;
                drop(parked);
                self.runs[level] = Some(path);
                return Ok(());
            };
            let output = self.name();
            merge_files(current, File::open(&previous)?, &output, cancel).await?;
            fs::remove_file(previous)?;
            current = File::open(&output)?;
            level += 1;
        }
    }

    /// Fold the ladder into a single strictly ordered run and open it for
    /// sequential streaming. `None` when no chunk was ever absorbed (an
    /// empty table).
    pub(super) async fn finish(mut self, cancel: &CancellationToken) -> Result<Option<File>> {
        let mut current: Option<File> = None;
        for level in 0..self.runs.len() {
            if let Some(path) = self.runs[level].take() {
                current = Some(if let Some(previous) = current {
                    let output = self.name();
                    merge_files(previous, File::open(&path)?, &output, cancel).await?;
                    fs::remove_file(path)?;
                    File::open(&output)?
                } else {
                    File::open(&path)?
                });
            }
        }
        Ok(current)
    }
}

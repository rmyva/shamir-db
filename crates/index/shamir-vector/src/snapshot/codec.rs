//! On-wire types, keyspace key layout, version constants and the dump
//! (write) path of the snapshot codec. The load path + delta-log live in
//! [`super::load`].

use super::manifest::{integrity_bytes, integrity_key, sweep_orphan_generations};
use crate::hnsw_adapter::HnswAdapter;
use bytes::{BufMut, Bytes, BytesMut};
use hnsw_rs::api::AnnT;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use shamir_index_core::kind::VectorMetric;
use shamir_storage::error::DbError;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_types::codecs::basic::postcard as postcard_codec;
use shamir_types::types::record_id::RecordId;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;

/// Target chunk size. ~1 MiB keeps each store record comfortably under the
/// memtable page size of every backend we ship (redb/sled/fjall all default
/// to multi-MiB pages) while bounding the per-chunk crc32 cost to a single
/// scan over 1 MiB.
const CHUNK_SIZE: usize = 1 << 20; // 1 MiB

/// Format version stamped into the sidecar and manifest. Bumped only on a
/// breaking layout change of the payload. The record frame ALSO carries a
/// format generation (the fourth byte of each record magic, see
/// `RECORD_FORMAT_GENERATION`); this constant is the inner snapshot-layout
/// version the payload itself starts with.
///
/// V5.3 (#412): bumped 1 → 2. A v2 sidecar MAY carry a `quantization:
/// Some(QuantMeta)` blob; the u8 graph (if quantized) is stored as additional
/// chunks under the same generation. A v2 sidecar with `quantization == None`
/// uses the non-quantized f32 path.
///
/// Postcard migration: bumped 2 → 3. Every snapshot record (manifest, sidecar,
/// chunk, quantizer blob, delta chunk) is now framed by `encode`/`decode` and
/// no longer bincode; the bincode layouts of versions 1 and 2 are removed, so
/// an old snapshot is refused with
/// [`SnapshotError::UnsupportedOldFormat`] (export from the previous release,
/// import into this one) instead of being mis-decoded.
pub(crate) const SNAPSHOT_FORMAT_VERSION: u16 = 3;

/// Metadata layout versions decoded by this build. Only the postcard layout
/// exists: the v1/v2 bincode layouts were removed with the migration. Graph
/// loading additionally requires the supported `hnsw_rs` version; 0.3.4 is
/// rejected with `VersionMismatch`, allowing the backend to rebuild from
/// source. Future unsupported metadata versions are also rejected.
pub(crate) const SNAPSHOT_SUPPORTED_VERSIONS: &[u16] = &[SNAPSHOT_FORMAT_VERSION];

/// The V5.3 (#412) marker stamped into `QuantMeta::method` for the SQ8
/// quantizer. A future method (PQ, BQ) would use a different string and a
/// different load branch.
pub(crate) const QUANT_METHOD_SQ8: &str = "sq8";

/// The `hnsw_rs` crate version this codec understands. Pinned to the exact
/// patch in `Cargo.toml` (the pin comment there explains why). `hnsw_rs`
/// does NOT export its version as a const, so we hard-code it here and
/// assert parity at load time — a dump written by a different `hnsw_rs`
/// version is refused with `VersionMismatch` rather than handed to a
/// loader that may panic on an unknown on-disk format.
pub(crate) const HNSW_RS_VERSION: &str = "0.3.5";

// The workspace builds hnsw_rs from `vendor/hnsw_rs` (lock-order fix for concurrent
// inserts). A build against the plain crates.io crate has no such marker and fails here.
const _: () = assert!(hnsw_rs::SHAMIR_REVERSE_UPDATE_LOCK_FIX);

/// Default basename passed to `hnsw_rs::file_dump`. The loader records the
/// ACTUAL basename (which `DumpInit` may uniquify on collision) in the
/// manifest; this constant is only the seed.
const DUMP_BASENAME_SEED: &str = "shamir";

/// 6-digit zero-padded decimal chunk index. 10^6 chunks × 1 MiB = 1 TiB per
/// dump file — comfortably past any realistic graph size, and the zero-padding
/// makes lexicographic key order == numeric order (so a prefix scan walks
/// chunks in order without a comparator).
const CHUNK_IDX_WIDTH: usize = 6;

/// V5.3 (#412) — Carrier for the quantized-dump manifest fields produced by
/// the u8-graph dump branch of [`dump_snapshot_with_gen`]. Stashed in a local
/// so the manifest writer below can populate `qgraph_chunks`/`qdata_chunks`/
/// `qbasename` without re-reading the sidecar.
struct QuantDumpInfo {
    /// The `QuantMeta` to be postcard-encoded into the sidecar's
    /// `quantization` field.
    meta: super::QuantMeta,
    /// Basename returned by `file_dump` for the u8 graph.
    qbasename: String,
    /// Number of chunks the `.hnsw.graph` (u8) file was sliced into.
    qgraph_chunks: u32,
    /// Number of chunks the `.hnsw.data` (u8) file was sliced into.
    qdata_chunks: u32,
}

/// Keyspace tag layout. `<keyspace>` is caller-supplied (the engine will pass
/// the vector index's own keyspace). All records the codec writes live under
/// `<keyspace>.g<N>.{graph|data}.KKKK`, `<keyspace>.g<N>.sidecar`, and
/// `<keyspace>.manifest`.
pub(super) fn chunk_key(keyspace: &str, gen: u32, section: &str, idx: usize) -> RecordKey {
    // `<keyspace>.g<N>.<section>.KKKKKK`
    Bytes::from(format!(
        "{ks}.g{gen}.{section}.{idx:0width$}",
        ks = keyspace,
        gen = gen,
        section = section,
        idx = idx,
        width = CHUNK_IDX_WIDTH,
    ))
    .into()
}

pub(super) fn sidecar_key(keyspace: &str, gen: u32) -> RecordKey {
    Bytes::from(format!("{ks}.g{gen}.sidecar", ks = keyspace)).into()
}

pub(super) fn manifest_key(keyspace: &str) -> RecordKey {
    Bytes::from(format!("{ks}.manifest", ks = keyspace)).into()
}

// `pub(crate)` test-only accessors — the codec owns the keyspace layout, so
// the snapshot tests ask it for the exact keys they need to mutate (corrupt
// a chunk, tamper with the sidecar). These are NOT part of the public API.

#[cfg(test)]
pub(crate) fn chunk_key_for_test(keyspace: &str, gen: u32, section: &str, idx: usize) -> RecordKey {
    chunk_key(keyspace, gen, section, idx)
}

#[cfg(test)]
pub(crate) fn sidecar_key_for_test(keyspace: &str, gen: u32) -> RecordKey {
    sidecar_key(keyspace, gen)
}

#[cfg(test)]
pub(crate) fn manifest_key_for_test(keyspace: &str) -> RecordKey {
    manifest_key(keyspace)
}

// ============================================================================
// Record framing (postcard inside a magic-tagged record)
// ============================================================================
//
// Every record this codec persists is `[magic: 4][postcard payload]`. The magic
// names the record kind (third byte) and the record-format generation (fourth
// byte), so a stale bincode record is refused by its first four bytes with a
// typed error instead of being handed to a decoder that could mis-read it. The
// payload's own leading field stays the inner snapshot-layout version
// (`SNAPSHOT_FORMAT_VERSION`), which the legacy probe reads before the full
// payload is decoded.
//
// No timestamp is written: nothing in the snapshot path consumes one, and
// dropping it makes an identical adapter dump to identical bytes (the parity
// suite compares the stored key/value set against an independent reference).

/// Length of the record magic that prefixes every record (`[magic][payload]`).
pub(super) const RECORD_MAGIC_LEN: usize = 4;

/// First two bytes of every record magic.
const RECORD_MAGIC_TAG: [u8; 2] = *b"SV";

/// Record-format generation, the fourth byte of every record magic. Bumped
/// when the FRAME changes (not the payload layout, which is
/// `SNAPSHOT_FORMAT_VERSION`). A record carrying another generation is refused
/// with `VersionMismatch`.
pub(super) const RECORD_FORMAT_GENERATION: u8 = b'1';

/// Record kind: the third magic byte plus the label used in error messages.
#[derive(Clone, Copy)]
pub(super) struct RecordKind {
    label: &'static str,
    tag: u8,
}

impl RecordKind {
    pub(super) const MANIFEST: Self = Self {
        label: "manifest",
        tag: b'M',
    };
    pub(super) const SIDECAR: Self = Self {
        label: "sidecar",
        tag: b'S',
    };
    pub(super) const CHUNK: Self = Self {
        label: "chunk",
        tag: b'C',
    };
    pub(super) const QUANT_META: Self = Self {
        label: "quantizer metadata",
        tag: b'Q',
    };
    pub(super) const DELTA: Self = Self {
        label: "delta chunk",
        tag: b'D',
    };

    pub(super) fn label(self) -> &'static str {
        self.label
    }

    fn magic(self) -> [u8; 4] {
        [
            RECORD_MAGIC_TAG[0],
            RECORD_MAGIC_TAG[1],
            self.tag,
            RECORD_FORMAT_GENERATION,
        ]
    }
}

/// The bincode `MetaEnvelope` magic every pre-postcard snapshot record began
/// with (`[magic "SDB2"][version u16][written_at_nanos u64][payload]`).
const OLD_ENVELOPE_MAGIC: [u8; 4] = *b"SDB2";

/// Pre-decode byte budget for a manifest record. A manifest is three chunk
/// counts, two basenames and the absorption boundary.
pub(super) const MANIFEST_RECORD_MAX_BYTES: usize = 64 * 1024;

/// Pre-decode byte budget for a sidecar record. The sidecar carries every
/// `internal -> vector` body, so it scales with the index (a 1M-point,
/// 128-dim f32 index is ~512 MiB); 1 GiB leaves headroom while still refusing
/// a corrupt length before any payload byte is decoded.
pub(super) const SIDECAR_RECORD_MAX_BYTES: usize = 1 << 30;

/// Pre-decode byte budget for one chunk record: a full chunk body plus its
/// header fields.
pub(super) const CHUNK_RECORD_MAX_BYTES: usize = CHUNK_SIZE + 64;

/// Pre-decode byte budget for the `QuantMeta` blob (two `dim`-sized f32
/// arrays, so a dim up to ~65k fits).
pub(super) const QUANT_META_RECORD_MAX_BYTES: usize = 1 << 20;

/// Pre-decode byte budget for one delta-chunk record (one transaction's worth
/// of vector mutations: 64 MiB ≈ 16M f32 coordinates).
pub(super) const DELTA_RECORD_MAX_BYTES: usize = 64 << 20;

/// Seal a payload into `[magic][postcard payload]`.
pub(super) fn encode<T>(kind: RecordKind, payload: &T) -> Result<Bytes, SnapshotError>
where
    T: Serialize + ?Sized,
{
    let body = postcard_codec::to_bytes(payload).map_err(|error| {
        SnapshotError::Serde(format!("{} record encode: {error}", kind.label()))
    })?;
    let mut record = BytesMut::with_capacity(body.len() + RECORD_MAGIC_LEN);
    record.put_slice(&kind.magic());
    record.put_slice(&body);
    Ok(record.freeze())
}

/// Open a sealed record, verifying the framing first and then decoding the
/// whole payload with the strict helper (byte cap, truncation and trailing
/// bytes refused).
pub(super) fn decode<T>(
    kind: RecordKind,
    record: &[u8],
    max_bytes: usize,
) -> Result<T, SnapshotError>
where
    T: DeserializeOwned,
{
    verify_framing(kind, record)?;
    let payload_budget = max_bytes.saturating_sub(RECORD_MAGIC_LEN);
    postcard_codec::from_bytes::<T>(&record[RECORD_MAGIC_LEN..], payload_budget)
        .map_err(|error| SnapshotError::Corrupt(format!("{} record decode: {error}", kind.label())))
}

/// Decode only the LEADING fields of a payload, tolerating the rest.
///
/// Postcard's `take_from_bytes` is used directly here (not the strict helper)
/// because a version probe must not consume - and therefore must not require -
/// the whole payload: that is exactly how a record written by a future layout
/// is refused as `VersionMismatch` instead of as a payload decode error.
pub(super) fn decode_prefix<T>(kind: RecordKind, record: &[u8]) -> Result<T, SnapshotError>
where
    T: DeserializeOwned,
{
    verify_framing(kind, record)?;
    postcard::take_from_bytes::<([u8; 4], T)>(record)
        .map(|((_, value), _rest)| value)
        .map_err(|error| {
            SnapshotError::Corrupt(format!("{} record header decode: {error}", kind.label()))
        })
}

fn verify_framing(kind: RecordKind, record: &[u8]) -> Result<(), SnapshotError> {
    let Some(head) = record.get(..RECORD_MAGIC_LEN) else {
        return Err(SnapshotError::Corrupt(format!(
            "{} record is shorter than the 4-byte record magic",
            kind.label()
        )));
    };
    if head == &OLD_ENVELOPE_MAGIC[..] {
        return Err(SnapshotError::UnsupportedOldFormat(format!(
            "{} record starts with the removed bincode MetaEnvelope magic \"SDB2\"",
            kind.label()
        )));
    }
    if head == &kind.magic()[..] {
        return Ok(());
    }
    if head.starts_with(&RECORD_MAGIC_TAG) && head[3] != RECORD_FORMAT_GENERATION {
        return Err(SnapshotError::VersionMismatch(format!(
            "{} record format generation {:#04x} is not the supported generation {:#04x}",
            kind.label(),
            head[3],
            RECORD_FORMAT_GENERATION
        )));
    }
    Err(SnapshotError::Corrupt(format!(
        "{} record magic {head:02x?} is not the expected {:02x?}",
        kind.label(),
        kind.magic()
    )))
}

/// Recognize the removed bincode chunk framing
/// (`[idx u32 LE][crc32 u32 LE][body_len u64 LE][body]`, crc over the body) so
/// an old chunk record is refused as such rather than as generic garbage. The
/// shape is only CLASSIFIED here - the record is refused either way.
fn is_bincode_chunk_record(record: &[u8]) -> bool {
    let Some(body_len) = record.len().checked_sub(16) else {
        return false;
    };
    let declared = u64::from_le_bytes(record[8..16].try_into().unwrap_or_default());
    let crc32 = u32::from_le_bytes(record[4..8].try_into().unwrap_or_default());
    usize::try_from(declared).is_ok_and(|len| len == body_len)
        && crc32 == crc32fast::hash(&record[16..])
}

pub(super) fn encode_manifest(manifest: &SnapshotManifest) -> Result<Vec<u8>, SnapshotError> {
    encode(RecordKind::MANIFEST, manifest).map(|record| record.to_vec())
}

pub(super) fn encode_sidecar(sidecar: &SnapshotSidecar) -> Result<Vec<u8>, SnapshotError> {
    encode(RecordKind::SIDECAR, sidecar).map(|record| record.to_vec())
}

/// Largest space `ChunkHeader`'s field varints can occupy on their own: `idx`
/// and `crc32` are `u32` (at most 5 bytes each), the body length a `usize`
/// (at most 10).
const CHUNK_HEADER_VARINT_MAX_BYTES: usize = 5 + 5 + 10;

/// Seal one chunk into `[magic][postcard payload]` in a single buffer of the
/// record's own size.
///
/// A chunk body is up to [`CHUNK_SIZE`] bytes and Postcard's alloc flavour
/// grows its `Vec` by DOUBLING, so encoding a full 1 MiB body would double the
/// buffer to 2 MiB mid-encode — twice the chunk, which is exactly what the
/// dump's allocation oracle refuses (the bincode writer this replaced sized
/// its buffer from an exact `serialized_size`). The body length is known
/// here, so the record fits one pre-sized buffer with no growth.
pub(super) fn encode_chunk_record(header: &ChunkHeader) -> Result<Bytes, SnapshotError> {
    let mut record =
        Vec::with_capacity(RECORD_MAGIC_LEN + CHUNK_HEADER_VARINT_MAX_BYTES + header.bytes.len());
    record.extend_from_slice(&RecordKind::CHUNK.magic());
    let record = postcard::to_extend(header, record).map_err(|error| {
        SnapshotError::Serde(format!(
            "{} record encode: {error}",
            RecordKind::CHUNK.label()
        ))
    })?;
    Ok(Bytes::from(record))
}

pub(super) fn decode_chunk_record(record: &[u8]) -> Result<ChunkHeader, SnapshotError> {
    decode(RecordKind::CHUNK, record, CHUNK_RECORD_MAX_BYTES).map_err(|error| match error {
        SnapshotError::Corrupt(_) if is_bincode_chunk_record(record) => {
            SnapshotError::UnsupportedOldFormat(
                "chunk record carries the removed bincode framing \
                 ([idx u32 LE][crc32 u32 LE][body_len u64 LE][body])"
                    .into(),
            )
        }
        other => other,
    })
}

pub(super) fn encode_quant_meta(meta: &super::QuantMeta) -> Result<Vec<u8>, SnapshotError> {
    encode(RecordKind::QUANT_META, meta).map(|record| record.to_vec())
}

pub(super) fn decode_quant_meta(blob: &[u8]) -> Result<super::QuantMeta, SnapshotError> {
    decode(RecordKind::QUANT_META, blob, QUANT_META_RECORD_MAX_BYTES)
}

// `pub(crate)` test hooks for the module's own encoders/decoders. They exist so
// the codec contract tests that live OUTSIDE this module (lifecycle, quant) can
// build and read records through the production framing instead of a mirror
// struct, and so they can reach `ChunkHeader` as plain parts (the type is
// module-private).

#[cfg(test)]
pub(crate) fn chunk_record_for_test(idx: u32, crc32: u32, bytes: &[u8]) -> Bytes {
    let header = ChunkHeader {
        idx,
        crc32,
        bytes: bytes.to_vec(),
    };
    encode_chunk_record(&header).expect("chunk header serializable")
}

#[cfg(test)]
pub(crate) fn chunk_record_parts_for_test(
    record: &[u8],
) -> Result<(u32, u32, Vec<u8>), SnapshotError> {
    decode_chunk_record(record).map(|header| (header.idx, header.crc32, header.bytes))
}

#[cfg(test)]
pub(crate) fn manifest_record_for_test(manifest: &SnapshotManifest) -> Vec<u8> {
    encode_manifest(manifest).expect("snapshot manifest serializable")
}

#[cfg(test)]
pub(crate) fn sidecar_record_for_test(sidecar: &SnapshotSidecar) -> Vec<u8> {
    encode_sidecar(sidecar).expect("snapshot sidecar serializable")
}

#[cfg(test)]
pub(crate) fn sidecar_from_record_for_test(bytes: &[u8]) -> Result<SnapshotSidecar, SnapshotError> {
    super::legacy::decode_sidecar(bytes)
}

#[cfg(test)]
pub(crate) fn quant_meta_record_for_test(meta: &super::QuantMeta) -> Vec<u8> {
    encode_quant_meta(meta).expect("quantizer metadata serializable")
}

#[cfg(test)]
pub(crate) fn quant_meta_from_record_for_test(
    blob: &[u8],
) -> Result<super::QuantMeta, SnapshotError> {
    decode_quant_meta(blob)
}

// ============================================================================
// On-wire types (postcard payloads)
// ============================================================================

/// crc32-checked chunk payload.
///
/// `bytes` is the raw file slice; `crc32` is `crc32fast::hash(&bytes)`. Load
/// verifies each chunk independently so a single bit-flip fails fast with the
/// exact chunk index in the error, rather than corrupting the whole load.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ChunkHeader {
    pub(super) idx: u32,
    pub(super) crc32: u32,
    pub(super) bytes: Vec<u8>,
}

/// Sidecar — everything the `hnsw_rs` graph dump does NOT carry.
///
/// Reserved-for-P5 fields are `Option`s left `None` so the layout is stable
/// when quantization lands.
#[derive(Clone, Serialize, Deserialize)]
pub struct SnapshotSidecar {
    /// Inner snapshot-layout version (`SNAPSHOT_FORMAT_VERSION`).
    pub format_version: u16,
    pub dim: u32,
    pub metric: VectorMetric,
    pub ef_search: usize,
    /// HNSW build parameters (read off the live graph via `Hnsw::get_*`).
    pub m: u8,
    pub max_layer: usize,
    pub ef_construction: usize,
    /// `next_id` counter — restored verbatim so post-load upserts do not
    /// collide with existing internals.
    pub next_id: usize,
    /// `internal -> RecordId` forward map.
    pub rid_map: Vec<(usize, RecordId)>,
    /// `RecordId -> internal` reverse map.
    pub rid_to_internal: Vec<(RecordId, usize)>,
    /// Tombstoned internals (soft-deleted graph nodes still referenced by
    /// the loaded graph; search filters them out).
    pub tombstones: Vec<usize>,
    /// `internal -> raw vector`. Kept so the small-index exact brute-force
    /// path (see `BRUTE_FORCE_MAX`) works immediately after load without a
    /// re-scan.
    pub vectors: Vec<(usize, Vec<f32>)>,
    /// `hnsw_rs` crate version that produced the dump. Loaded into the
    /// adapter only for diagnostics today; a future bump can refuse to load
    /// a foreign version by comparing against the build-time constant.
    pub hnsw_rs_version: String,
    /// RESERVED (P5 quantization). Always `None` in V2.1.
    ///
    /// V5.3 (#412): `Some(postcard(QuantMeta))` (a `SVQ1` tagged record) for a
    /// quantized snapshot; `None` for a non-quantized one.
    #[serde(default)]
    pub quantization: Option<Vec<u8>>,
    /// V5.3 (#412): `internal -> u8 codes` for a fitted quantized adapter.
    /// Empty for a non-quantized snapshot. The u8 graph dump carries its own
    /// copy of the codes inside `Point<T>` DataPoints, but the graph does
    /// NOT expose a `get_vector(id)` accessor — so this map is the
    /// authoritative source for rescore + brute-force on load.
    #[serde(default)]
    pub vectors_u8: Vec<(usize, Vec<u8>)>,
    /// crc32 over the concatenation `[graph_file_bytes, data_file_bytes]` —
    /// a cross-section integrity check independent of the per-chunk crc32s.
    pub sections_crc32: u32,
    /// Total byte length of the `.hnsw.graph` file (sum of `graph` chunks).
    pub graph_len: u64,
    /// Total byte length of the `.hnsw.data` file (sum of `data` chunks).
    pub data_len: u64,
}

/// Manifest — points at the active generation.
///
/// `gen` is the snapshot generation index. V2.1 always writes a single
/// generation (`gen = 0`); the generation-flip protocol (#402) bumps it on
/// each new snapshot and atomically flips the manifest to the new gen once
/// the chunks + sidecar are durable.
///
/// `delta_applied_upto` (V2.3 / #402) records the number of delta chunks the
/// snapshot already accounts for: the snapshot was taken from a graph that
/// had absorbed delta chunks `0..delta_applied_upto` (i.e. chunks with index
/// `< delta_applied_upto`). On restart the replay therefore walks only chunks
/// with index `>= delta_applied_upto`, and a generation flip (which writes a
/// fresh snapshot over a fully-rebuilt graph) sets this to the current
/// `next_delta_idx` (so every chunk written so far is absorbed + pruned).
/// A `0` value means "no delta has been absorbed" — either a fresh V2.1
/// snapshot, or a V2.3 snapshot taken before any delta chunks existed.
///
/// V5.3 (#412): `qgraph_chunks`/`qdata_chunks` carry the chunk counts for the
/// quantized u8 graph dump. They are `0` for a non-quantized snapshot (the
/// `qgraph`/`qdata` sections are absent). For a quantized v2 snapshot they
/// point at the `<keyspace>.g<N>.{qgraph|qdata}.KKKK` chunks.
#[derive(Clone, Serialize, Deserialize)]
pub struct SnapshotManifest {
    /// Inner snapshot-layout version.
    pub format_version: u16,
    /// Active generation index.
    pub gen: u32,
    /// Number of chunks the `.hnsw.graph` file was sliced into.
    pub graph_chunks: u32,
    /// Number of chunks the `.hnsw.data` file was sliced into.
    pub data_chunks: u32,
    /// V5.3 (#412): number of chunks the quantized `.hnsw.graph` (u8) file
    /// was sliced into. `0` for a non-quantized snapshot.
    #[serde(default)]
    pub qgraph_chunks: u32,
    /// V5.3 (#412): number of chunks the quantized `.hnsw.data` (u8) file
    /// was sliced into. `0` for a non-quantized snapshot.
    #[serde(default)]
    pub qdata_chunks: u32,
    /// Basename `hnsw_rs::file_dump` ACTUALLY used for this dump. `DumpInit`
    /// can uniquify the basename on a name collision, so we MUST store the
    /// returned name — the load path rebuilds the temp files under this name.
    pub basename: String,
    /// V5.3 (#412): basename used for the quantized u8 graph dump (when
    /// `qgraph_chunks > 0`). Stored separately because `DumpInit` may
    /// uniquify it independently of the f32 basename.
    #[serde(default)]
    pub qbasename: String,
    /// Number of delta chunks absorbed into the snapshot's graph (V2.3 / #402).
    /// On restart, replay walks only chunks with index `>= delta_applied_upto`.
    /// `0` = no delta absorbed yet (fresh snapshot). Set to `next_delta_idx`
    /// by a generation flip so every chunk written so far is absorbed + pruned.
    pub delta_applied_upto: u64,
}

// ============================================================================
// Errors
// ============================================================================

/// All snapshot codec failures. `Corrupt` is the crc32 mismatch;
/// `VersionMismatch` is either the record format generation or the inner
/// snapshot layout version disagreeing with what this build understands;
/// `UnsupportedOldFormat` is a record written by the removed bincode format.
#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("snapshot corrupt: {0}")]
    Corrupt(String),
    #[error("snapshot version mismatch: {0}")]
    VersionMismatch(String),
    /// The record on disk was written by the removed bincode format. Alpha has
    /// no in-place upgrade path: the snapshot has to be exported by the
    /// previous release and imported into this one (or rebuilt from the data
    /// store, which the vector backend does on its own).
    #[error(
        "snapshot uses an unsupported old format ({0}); export it with the previous release and \
         import it into this one"
    )]
    UnsupportedOldFormat(String),
    #[error("snapshot I/O error: {0}")]
    Io(String),
    #[error("snapshot serde error: {0}")]
    Serde(String),
    #[error("snapshot backend error: {0}")]
    Backend(String),
    #[error("snapshot storage error: {0}")]
    Db(#[source] Box<DbError>),
    #[error("snapshot not found (no manifest for keyspace)")]
    NotFound,
}

impl From<std::io::Error> for SnapshotError {
    fn from(e: std::io::Error) -> Self {
        SnapshotError::Io(e.to_string())
    }
}

impl From<DbError> for SnapshotError {
    fn from(e: DbError) -> Self {
        match e {
            DbError::NotFound(_) => SnapshotError::NotFound,
            other => SnapshotError::Db(Box::new(other)),
        }
    }
}

// ============================================================================
// Dump path
// ============================================================================

/// Dump a fresh initial generation (zero on a fresh keyspace; subsequent
/// generations are selected after reading the manifest). Callers needing the
/// actual selected value must read the manifest afterward.
///
/// Dump files are streamed using small transactions so source files and all
/// serialized chunks are never retained together.
pub async fn dump_snapshot(
    adapter: &HnswAdapter,
    store: &Arc<dyn Store>,
    keyspace: &str,
) -> Result<(), SnapshotError> {
    dump_snapshot_with_gen(adapter, store, keyspace, 0).await
}

/// The explicit generation is a requested value. If it is the verified active
/// generation, the writer selects its checked successor to avoid overwriting
/// records the published manifest still references. Readers needing the actual
/// published generation must use `read_manifest`.
///
/// V5.3 (#412): For a fitted quantized adapter (`adapter.is_quantized()`),
/// this dumps the u8 graph into a SECOND pair of chunk sections
/// (`qgraph`/`qdata`) under the same generation AND stamps the quantizer
/// params into the sidecar (`quantization = Some(postcard(QuantMeta))`). For
/// a non-quantized adapter, the dump is identical to the pre-#412 codec
/// (only `graph`/`data` sections, `quantization = None`).
pub async fn dump_snapshot_with_gen(
    adapter: &HnswAdapter,
    store: &Arc<dyn Store>,
    keyspace: &str,
    gen: u32,
) -> Result<(), SnapshotError> {
    // The parts below are read one after another: a fit in between would leave
    // a snapshot whose maps and graph belong to different representations.
    let settled = adapter
        .settled_representation()
        .ok_or_else(|| SnapshotError::Backend("SQ8 fit is not finished".into()))?;
    let (_, quantized) = settled;
    let verified_active = match super::load::read_manifest(store, keyspace).await {
        Ok(active) => Some(active),
        Err(
            SnapshotError::NotFound
            | SnapshotError::Corrupt(_)
            | SnapshotError::VersionMismatch(_)
            | SnapshotError::UnsupportedOldFormat(_),
        ) => None,
        Err(error) => return Err(error),
    };
    let mut gen = gen;
    if let Some(active) = verified_active.as_ref() {
        if gen == active.gen {
            gen = active
                .gen
                .checked_add(1)
                .ok_or_else(|| SnapshotError::Backend("snapshot generation exhausted".into()))?;
        }
        sweep_orphan_generations(store, keyspace, active.gen).await?;
    }

    // ---- 1. file_dump the f32 graph in a TempDir (CPU/IO) ----------------
    // The f32 graph is dumped UNLESS this is a fitted quantized adapter
    // (#418): post-fit it has dropped the f32 graph, and the u8 graph plus
    // `vectors_u8` codes are authoritative. In that case preserve the
    // established zero-length graph/data sections.
    let mut dump_dirs = Vec::new();
    let (basename, graph_path, data_path) = if let Some(hnsw) = adapter.hnsw_load() {
        let dump_dir = tempfile::tempdir()?;
        let dump_dir_path = dump_dir.path().to_path_buf();
        let basename_seed = DUMP_BASENAME_SEED.to_string();
        let basename = tokio::task::spawn_blocking(move || {
            // `file_dump` is a trait method, available through `use AnnT`.
            hnsw.file_dump(&dump_dir_path, &basename_seed)
                .map_err(|e| SnapshotError::Io(format!("hnsw_rs file_dump failed: {e}")))
        })
        .await
        .map_err(|e| SnapshotError::Io(format!("spawn_blocking join error: {e}")))??;
        let graph = dump_dir.path().join(format!("{basename}.hnsw.graph"));
        let data = dump_dir.path().join(format!("{basename}.hnsw.data"));
        dump_dirs.push(dump_dir);
        (basename, Some(graph), Some(data))
    } else {
        (DUMP_BASENAME_SEED.to_string(), None, None)
    };

    let mut ops = Vec::with_capacity(4);
    let hasher = crc32fast::Hasher::new();
    let (graph_chunks, graph_len, hasher) =
        stream_section(graph_path, keyspace, "graph", store, gen, &mut ops, hasher).await?;
    let (data_chunks, data_len, hasher) =
        stream_section(data_path, keyspace, "data", store, gen, &mut ops, hasher).await?;
    if !ops.is_empty() {
        store.transact(std::mem::take(&mut ops)).await?;
    }

    // ---- 2b. V5.3 (#412): dump the u8 graph for a fitted adapter ---------
    //
    // For a quantized adapter we file_dump the u8 graph into a SECOND pair
    // of sections (`qgraph`/`qdata`) under a distinct basename. The sidecar
    // carries the quantizer params so load can reconstruct ShamirDistU8 and
    // the u8 graph together.
    //
    // `quant_dump` carries the manifest-side fields (chunk counts + basename)
    // out of the branch so the manifest writer below can populate them.
    let (quant_dump, hasher) = if quantized {
        let q = adapter
            .quantizer()
            .ok_or_else(|| SnapshotError::Backend("fitted adapter has no quantizer".into()))?;
        // Build a QuantMeta from the frozen quantizer.
        let meta = super::QuantMeta::from_quantizer(q);
        let hnsw_u8 = adapter
            .hnsw_u8_handle()
            .ok_or_else(|| SnapshotError::Backend("fitted adapter has no u8 graph".into()))?;
        let dump_dir_q = tempfile::tempdir()?;
        let dump_dir_path_q: PathBuf = dump_dir_q.path().to_path_buf();
        let basename_seed_q = format!("{}q", DUMP_BASENAME_SEED);
        let hnsw_u8_for_dump = Arc::clone(&hnsw_u8);
        let qbasename = tokio::task::spawn_blocking(move || {
            hnsw_u8_for_dump
                .file_dump(&dump_dir_path_q, &basename_seed_q)
                .map_err(|e| SnapshotError::Io(format!("hnsw_rs file_dump (u8) failed: {e}")))
        })
        .await
        .map_err(|e| SnapshotError::Io(format!("spawn_blocking join error: {e}")))??;

        let qgraph_path = dump_dir_q.path().join(format!("{qbasename}.hnsw.graph"));
        let qdata_path = dump_dir_q.path().join(format!("{qbasename}.hnsw.data"));
        dump_dirs.push(dump_dir_q);
        let (qgraph_chunks, _, next_hasher) = stream_section(
            Some(qgraph_path),
            keyspace,
            "qgraph",
            store,
            gen,
            &mut ops,
            hasher,
        )
        .await?;
        let (qdata_chunks, _, final_hasher) = stream_section(
            Some(qdata_path),
            keyspace,
            "qdata",
            store,
            gen,
            &mut ops,
            next_hasher,
        )
        .await?;
        if !ops.is_empty() {
            store.transact(std::mem::take(&mut ops)).await?;
        }

        (
            Some(QuantDumpInfo {
                meta,
                qbasename,
                qgraph_chunks,
                qdata_chunks,
            }),
            final_hasher,
        )
    } else {
        (None, hasher)
    };

    // ---- 3. build the sidecar --------------------------------------------
    //
    // Read adapter state via the pub(crate) accessors + cursor scans. The
    // cursors run synchronously here — they touch a snapshot of the live
    // scc HashMaps; concurrent upserts can race, but P2 dumps are an
    // explicit, infrequent, caller-driven action (the engine will gate them
    // behind a quiesce in #402), not a hot-path concern.
    let mut rid_map: Vec<(usize, RecordId)> = Vec::new();
    adapter.for_each_rid_map(|internal, rid| rid_map.push((internal, rid)));

    let mut rid_to_internal: Vec<(RecordId, usize)> = Vec::new();
    adapter.for_each_rid_to_internal(|rid, internal| rid_to_internal.push((rid, internal)));

    let mut tombstones: Vec<usize> = Vec::new();
    adapter.for_each_deleted(|internal| tombstones.push(internal));

    let mut vectors: Vec<(usize, Vec<f32>)> = Vec::new();
    adapter.for_each_vector(|internal, v| vectors.push((internal, v.to_vec())));

    // V5.3 (#412): for a fitted adapter, also serialise the u8 codes
    // (`vectors_u8`) into the sidecar. The u8 graph dump carries its own
    // copy of the codes inside `Point<T>` DataPoints, but the graph does
    // NOT expose a `get_vector(id)` accessor — so the sidecar's `vectors_u8`
    // is the authoritative source for rescore + brute-force on load.
    let mut vectors_u8: Vec<(usize, Vec<u8>)> = Vec::new();
    if quantized {
        adapter.for_each_vector_u8(|internal, codes| vectors_u8.push((internal, codes.to_vec())));
    }

    let sections_crc32 = hasher.finalize();

    // Encode the quantization sidecar blob (if any).
    let quantization_blob: Option<Vec<u8>> = match &quant_dump {
        Some(info) => Some(encode_quant_meta(&info.meta)?),
        None => None,
    };

    // #418 — build params come from whichever graph is resident: the f32
    // graph (non-quant / pre-fit) or, when it has been dropped post-fit, the
    // u8 graph (m/max_layer/ef_construction are identical across the two —
    // both built from the same HnswConfig). `None` only if BOTH are absent,
    // an invariant violation surfaced as a snapshot error.
    let (m, max_layer, ef_construction) = adapter
        .build_params()
        .ok_or_else(|| SnapshotError::Backend("no graph resident (neither f32 nor u8)".into()))?;
    let sidecar = SnapshotSidecar {
        format_version: SNAPSHOT_FORMAT_VERSION,
        dim: adapter.dim_field(),
        metric: adapter.metric_field(),
        ef_search: adapter.ef_search_field(),
        m,
        max_layer,
        ef_construction,
        next_id: adapter.next_id_value(),
        rid_map,
        rid_to_internal,
        tombstones,
        vectors,
        hnsw_rs_version: HNSW_RS_VERSION.to_string(),
        quantization: quantization_blob,
        sections_crc32,
        graph_len,
        data_len,
        // V5.3 (#412): carry the u8 codes for the quantized path.
        vectors_u8,
    };
    // ---- 4. build the manifest -------------------------------------------
    //
    // V5.3 (#412): populate `qgraph_chunks`/`qdata_chunks`/`qbasename` for a
    // quantized dump (extracted from the `QuantDumpInfo` stashed by the dump
    // branch).
    let (qgraph_chunks, qdata_chunks, qbasename) = match &quant_dump {
        Some(info) => (
            info.qgraph_chunks,
            info.qdata_chunks,
            info.qbasename.clone(),
        ),
        None => (0u32, 0u32, String::new()),
    };
    let manifest = SnapshotManifest {
        format_version: SNAPSHOT_FORMAT_VERSION,
        gen,
        graph_chunks,
        data_chunks,
        qgraph_chunks,
        qdata_chunks,
        basename: basename.clone(),
        qbasename,
        // V2.1 dumps (gen 0, no delta log in play) carry `delta_applied_upto
        // = 0`. The generation-flip path (`flip_generation`) overrides this
        // with the index of the last delta chunk it just absorbed + pruned.
        delta_applied_upto: 0,
    };
    let manifest_bytes = encode_manifest(&manifest)?;

    let sidecar_bytes = tokio::task::spawn_blocking(move || encode_sidecar(&sidecar))
        .await
        .map_err(|e| SnapshotError::Io(format!("spawn_blocking join error: {e}")))??;
    let integrity = integrity_bytes(&manifest_bytes, &sidecar_bytes);
    ops.push(KvOp::Set(
        sidecar_key(keyspace, gen),
        Bytes::from(sidecar_bytes),
    ));
    ops.push(KvOp::Set(integrity_key(keyspace), integrity));
    ops.push(KvOp::Set(
        manifest_key(keyspace),
        Bytes::from(manifest_bytes),
    ));
    if adapter.settled_representation() != Some(settled) {
        return Err(SnapshotError::Backend(
            "SQ8 fit overlapped the snapshot".into(),
        ));
    }
    store.transact(ops).await?;
    Ok(())
}

async fn stream_section(
    path: Option<PathBuf>,
    keyspace: &str,
    section: &str,
    store: &Arc<dyn Store>,
    gen: u32,
    ops: &mut Vec<KvOp>,
    mut hasher: crc32fast::Hasher,
) -> Result<(u32, u64, crc32fast::Hasher), SnapshotError> {
    let Some(path) = path else {
        let header = ChunkHeader {
            idx: 0,
            crc32: crc32fast::hash(&[]),
            bytes: Vec::new(),
        };
        ops.push(KvOp::Set(
            chunk_key(keyspace, gen, section, 0),
            encode_chunk_record(&header)?,
        ));
        return Ok((1, 0, hasher));
    };

    let mut idx = 0u32;
    let mut total = 0u64;
    loop {
        let path_for_read = path.clone();
        let start = idx;
        let hasher_for_batch = hasher.clone();
        let (batch, next_hasher, batch_bytes) = tokio::task::spawn_blocking(move || {
            let mut file = File::open(path_for_read)?;
            file.seek(std::io::SeekFrom::Start(
                u64::from(start) * CHUNK_SIZE as u64,
            ))?;
            let mut records: Vec<(u32, Bytes)> = Vec::with_capacity(4);
            let mut batch_hasher = hasher_for_batch;
            let mut batch_bytes = 0u64;
            for offset in 0..4u32 {
                let mut bytes = vec![0; CHUNK_SIZE];
                let mut used = 0;
                loop {
                    match file.read(&mut bytes[used..]) {
                        Ok(0) => break,
                        Ok(count) => used += count,
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
                if used == 0 {
                    break;
                }
                batch_bytes += used as u64;
                batch_hasher.update(&bytes[..used]);
                bytes.truncate(used);
                let header = ChunkHeader {
                    idx: start + offset,
                    crc32: crc32fast::hash(&bytes),
                    bytes,
                };
                let encoded = encode_chunk_record(&header)?;
                records.push((start + offset, encoded));
                if used < CHUNK_SIZE {
                    break;
                }
            }
            Ok::<_, SnapshotError>((records, batch_hasher, batch_bytes))
        })
        .await
        .map_err(|e| SnapshotError::Io(format!("spawn_blocking join error: {e}")))??;

        if batch.is_empty() {
            if idx == 0 {
                let header = ChunkHeader {
                    idx: 0,
                    crc32: crc32fast::hash(&[]),
                    bytes: Vec::new(),
                };
                ops.push(KvOp::Set(
                    chunk_key(keyspace, gen, section, 0),
                    encode_chunk_record(&header)?,
                ));
                return Ok((1, 0, hasher));
            }
            break;
        }
        let batch_len = batch.len();
        for (chunk_idx, encoded) in batch {
            ops.push(KvOp::Set(
                chunk_key(keyspace, gen, section, chunk_idx as usize),
                encoded,
            ));
        }
        hasher = next_hasher;
        total += batch_bytes;
        if ops.len() >= 4 {
            store.transact(std::mem::take(ops)).await?;
        }
        idx += batch_len as u32;
        if batch_len < 4 {
            break;
        }
    }
    Ok((idx, total, hasher))
}

//! Shared harness for the hostile-input suite (ported from the #2132 fuzz
//! lane, task #2214 round 2).
//!
//! Seeds are produced ONLY by the in-crate writers:
//! * manifest/sidecar records via `codec::encode_manifest` /
//!   `codec::encode_sidecar` - the exact writer path `codec.rs` uses in
//!   `dump_snapshot_with_gen`;
//! * chunk records via `codec::encode_chunk_record` - the exact shape
//!   `stream_section` writes;
//! * integrity records via the codec's own `integrity_bytes`.
//!
//! No hand-typed serialized literals. Every decoder invocation is
//! panic-guarded (sync: `catch_unwind`; async: `tokio::spawn` so a panic
//! surfaces as `JoinError`) and diagnostics identify case / offset / byte /
//! detail / an input prefix capped at 128 bytes. Async cases additionally
//! apply a 30-second `tokio::time::timeout` around the `JoinHandle` and
//! abort the child task on timeout (hang control); sync cases assert
//! per-case duration AFTER the case runs (post-run measurement only).
//!
//! Code caps cited (source):
//! * `load.rs` (load_snapshot_with_intent): `dim == 0`, `m == 0`,
//!   `max_layer == 0 || max_layer > 16`, `ef_construction == 0`,
//!   per-vector length != dim → "invalid dimensions or HNSW parameters";
//!   quantized consistency check; `validate_basename`; per-chunk `idx` and
//!   crc32 verification (`stream_section_to_file`); cross-section crc32;
//!   `verify_section_len`.
//! * `codec.rs`: `SNAPSHOT_FORMAT_VERSION = 3`,
//!   `SNAPSHOT_SUPPORTED_VERSIONS = &[3]`, record magics `SVM1`/`SVS1`/`SVC1`
//!   with the `MANIFEST_RECORD_MAX_BYTES` (64 KiB), `SIDECAR_RECORD_MAX_BYTES`
//!   (1 GiB) and `CHUNK_RECORD_MAX_BYTES` (1 MiB + 64) decode budgets
//!   enforced BEFORE any payload byte is decoded, `HNSW_RS_VERSION = "0.3.5"`.
//! * `manifest.rs`: `validate_basename` (portable filename component incl.
//!   Windows reserved names), `verify_integrity` (crc32 over
//!   `len || manifest || sidecar`).
//!
//! Absent caps (verified by reading the source, asserted where cheap):
//! * the record frame and payloads carry NO checksum of their own (the chunk
//!   body crc32 and the `SVI\x01` metadata companion are separate records),
//!   so a payload-byte substitution inside one valid record can still decode
//!   silently. Decode budgets bound the INPUT, not the declared element
//!   counts: excessive allocation is bounded by serde's `size_hint` caution
//!   cap (4096) inside serde's `Vec`/`String` deserialization plus the
//!   postcard varint width. `streaming_acceptance/allocation_counter.rs`
//!   already installs the process-wide `#[global_allocator]` for this test
//!   binary — a second allocator is illegal, so no test-only allocation
//!   instrumentation is added here.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use shamir_index_core::kind::VectorMetric;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_types::types::record_id::RecordId;

use crate::snapshot::codec::{
    chunk_key, encode_chunk_record, encode_manifest, encode_sidecar, manifest_key, sidecar_key,
    ChunkHeader,
};
use crate::snapshot::legacy::decode_manifest;
use crate::snapshot::manifest::{integrity_bytes, integrity_key};
use crate::snapshot::{
    load_snapshot, read_manifest, SnapshotManifest, SnapshotSidecar, HNSW_RS_VERSION,
    SNAPSHOT_FORMAT_VERSION,
};

pub(crate) const KS: &str = "hostile.vs";
pub(crate) const DIM: u32 = 2;

/// Byte values required by the case matrix (issue #2132).
pub(crate) const MUTATION_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

// ===========================================================================
// Deterministic pseudo-random sample (fixed seed, std only)
// ===========================================================================

pub(crate) struct Xorshift(pub(crate) u64);

impl Xorshift {
    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

// ===========================================================================
// Shared hostile-input harness
// ===========================================================================

pub(crate) fn input_prefix(input: &[u8]) -> String {
    let take = input.len().min(128);
    let mut text = String::with_capacity(take * 2 + 3);
    text.push('[');
    for byte in &input[..take] {
        text.push_str(&format!("{byte:02x}"));
    }
    if input.len() > take {
        text.push_str("...");
    }
    text.push(']');
    text
}

/// Diagnostic suffix for async messages: the <=128-byte input-prefix hex when
/// raw input bytes are available, otherwise nothing (the `detail` mutation
/// description already carried by the message is the only report).
fn input_suffix(input: Option<&[u8]>) -> String {
    match input {
        Some(bytes) => format!(" input_prefix={}", input_prefix(bytes)),
        None => String::new(),
    }
}

pub(crate) fn stride_of(len: usize) -> usize {
    if len <= 512 {
        1
    } else {
        len.div_ceil(512)
    }
}

/// One sync hostile case: no panic, bounded post-run wall time. Both the
/// panic and the wall-time-budget failure messages carry the case label,
/// offset/byte (when present) and the <=128-byte input-prefix hex.
pub(crate) fn run_case(
    case: &str,
    offset: Option<usize>,
    byte: Option<u8>,
    input: &[u8],
    f: impl FnOnce(),
) {
    let started = Instant::now();
    let outcome = catch_unwind(AssertUnwindSafe(f));
    let elapsed = started.elapsed();
    assert!(
        outcome.is_ok(),
        "decoder panicked: case={case} offset={offset:?} byte={byte:?} input_prefix={}",
        input_prefix(input)
    );
    assert!(
        elapsed < Duration::from_secs(30),
        "case {case} (offset={offset:?}, byte={byte:?}) took {elapsed:?} — \
         exceeded the 30s hostile-input hang bound, input_prefix={}",
        input_prefix(input)
    );
}

pub(crate) fn expect_rejected(case: &str, offset: Option<usize>, byte: Option<u8>, input: &[u8]) {
    run_case(case, offset, byte, input, || {
        let outcome = decode_manifest(input);
        assert!(
            outcome.is_err(),
            "case {case} (offset={offset:?}, byte={byte:?}) was ACCEPTED, \
             input_prefix={}",
            input_prefix(input)
        );
    });
}

// ===========================================================================
// Writer-derived seeds
// ===========================================================================

pub(crate) fn rid(seed: u8) -> RecordId {
    let mut id = [0u8; 16];
    id[0] = seed;
    RecordId(id)
}

/// Exactly the manifest `dump_snapshot_with_gen` would write for a fresh
/// non-quantized snapshot (codec.rs: `encode_manifest`).
pub(crate) fn manifest_bytes() -> Vec<u8> {
    encode_manifest(&SnapshotManifest {
        format_version: SNAPSHOT_FORMAT_VERSION,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 0,
        qdata_chunks: 0,
        basename: "shamir".to_string(),
        qbasename: String::new(),
        delta_applied_upto: 0,
    })
    .expect("manifest record encodes")
}

pub(crate) fn manifest_with_version(version: u16) -> Vec<u8> {
    // Mutate the writer's seed field-by-field via the writer itself: rebuild
    // the struct and re-encode (never hand-edit serialized bytes to obtain a
    // valid seed).
    encode_manifest(&SnapshotManifest {
        format_version: version,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 0,
        qdata_chunks: 0,
        basename: "shamir".to_string(),
        qbasename: String::new(),
        delta_applied_upto: 0,
    })
    .expect("manifest record encodes")
}

pub(crate) fn valid_vectors() -> Vec<(usize, Vec<f32>)> {
    vec![(0, vec![1.0, 2.0]), (1, vec![3.0, 4.0])]
}

/// Exactly the sidecar `dump_snapshot_with_gen` would write for a small
/// non-quantized snapshot (codec.rs: `encode_sidecar`).
pub(crate) fn sidecar_bytes(
    vectors: Vec<(usize, Vec<f32>)>,
    quantization: Option<Vec<u8>>,
    hnsw_rs_version: &str,
) -> Vec<u8> {
    encode_sidecar(&SnapshotSidecar {
        format_version: SNAPSHOT_FORMAT_VERSION,
        dim: DIM,
        metric: VectorMetric::L2,
        ef_search: 16,
        m: 16,
        max_layer: 4,
        ef_construction: 64,
        next_id: 2,
        rid_map: vec![(0, rid(1)), (1, rid(2))],
        rid_to_internal: vec![(rid(1), 0), (rid(2), 1)],
        tombstones: Vec::new(),
        vectors,
        hnsw_rs_version: hnsw_rs_version.to_string(),
        quantization,
        vectors_u8: Vec::new(),
        sections_crc32: 0, // crc32 of two empty sections == 0 (empty updates)
        graph_len: 0,
        data_len: 0,
    })
    .expect("sidecar record encodes")
}

/// Manifest declaring one quantized graph + data section (writer-stamped).
pub(crate) fn quant_manifest_bytes() -> Vec<u8> {
    encode_manifest(&SnapshotManifest {
        format_version: SNAPSHOT_FORMAT_VERSION,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 1,
        qdata_chunks: 1,
        basename: "shamir".to_string(),
        qbasename: "shamirq".to_string(),
        delta_applied_upto: 0,
    })
    .expect("manifest record encodes")
}

/// Metadata set for a quantizer-consistent store: manifest declaring
/// quantized sections + sidecar + one empty chunk per section + integrity.
pub(crate) fn quantized_entries(manifest: &[u8], sidecar: &[u8]) -> Vec<(RecordKey, Vec<u8>)> {
    vec![
        (manifest_key(KS), manifest.to_vec()),
        (sidecar_key(KS, 0), sidecar.to_vec()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (chunk_key(KS, 0, "qgraph", 0), empty_chunk()),
        (chunk_key(KS, 0, "qdata", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(manifest, sidecar).to_vec(),
        ),
    ]
}

/// The chunk record `stream_section` writes for a zero-length section.
pub(crate) fn empty_chunk() -> Vec<u8> {
    encode_chunk_record(&ChunkHeader {
        idx: 0,
        crc32: crc32fast::hash(&[]),
        bytes: Vec::new(),
    })
    .expect("chunk record encodes")
    .to_vec()
}

pub(crate) fn chunk_with(idx: u32, crc32: u32, bytes: Vec<u8>) -> Vec<u8> {
    encode_chunk_record(&ChunkHeader { idx, crc32, bytes })
        .expect("chunk record encodes")
        .to_vec()
}

pub(crate) async fn store_with(entries: Vec<(RecordKey, Vec<u8>)>) -> Arc<dyn Store> {
    let store = InMemoryStore::new();
    let ops = entries
        .into_iter()
        .map(|(key, value)| KvOp::Set(key, Bytes::from(value)))
        .collect();
    store.transact(ops).await.unwrap();
    Arc::new(store)
}

/// Valid metadata set: manifest + sidecar + one empty graph/data chunk +
/// matching integrity record.
pub(crate) async fn valid_entries() -> Vec<(RecordKey, Vec<u8>)> {
    let manifest = manifest_bytes();
    let sidecar = sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION);
    vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ]
}

/// Wall-clock budget for one async hostile case. The `tokio::time::timeout`
/// around the `JoinHandle` makes a hung child fail the case (and aborts it).
pub(crate) const ASYNC_CASE_TIMEOUT: Duration = Duration::from_secs(30);

/// Async hostile case against the full `load_snapshot` path. The call runs
/// on a spawned task so a panic is captured as `JoinError`, never torn down
/// by the harness; a 30-second timeout + `abort()` turns a hang into a
/// failure. `detail` is a free-form description of the hostile mutation;
/// `input` is the raw seed bytes when at hand — failure and timeout
/// messages then include the case label and the <=128-byte input-prefix hex,
/// otherwise only the case label and `detail` (never a fabricated hex).
pub(crate) async fn assert_load_rejects(
    case: &str,
    store: Arc<dyn Store>,
    detail: &str,
    input: Option<&[u8]>,
) {
    let started = Instant::now();
    let case_owned = case.to_string();
    let detail_owned = detail.to_string();
    let input_suffix_owned = input_suffix(input);
    let mut handle = tokio::spawn(async move {
        let result = load_snapshot(&store, KS).await;
        result.err()
    });
    let joined = tokio::time::timeout(ASYNC_CASE_TIMEOUT, &mut handle).await;
    match joined {
        Ok(Ok(Some(error))) => eprintln!("hostile load case {case_owned}: rejected with {error}"),
        Ok(Ok(None)) => panic!(
            "hostile case {case_owned} was ACCEPTED by load_snapshot \
             (detail={detail_owned}{input_suffix_owned})"
        ),
        Ok(Err(join)) => panic!(
            "hostile case {case_owned} panicked: {join} \
             (detail={detail_owned}{input_suffix_owned})"
        ),
        Err(_) => {
            handle.abort();
            panic!(
                "hostile case {case_owned} TIMED OUT after {:?} — possible hang \
                 (detail={detail_owned}{input_suffix_owned})",
                ASYNC_CASE_TIMEOUT
            );
        }
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "case {case_owned} took {elapsed:?}"
    );
}

/// Async hostile case against the metadata-read path (`read_manifest`,
/// which includes `verify_integrity`). Diagnostics follow the same rule as
/// `assert_load_rejects`: case label always; <=128-byte input-prefix hex
/// when raw bytes are available; `detail` field-mutation description when
/// they are not.
pub(crate) async fn assert_read_manifest_rejects(
    case: &str,
    store: Arc<dyn Store>,
    detail: &str,
    input: Option<&[u8]>,
) {
    let started = Instant::now();
    let case_owned = case.to_string();
    let detail_owned = detail.to_string();
    let input_suffix_owned = input_suffix(input);
    let mut handle = tokio::spawn(async move {
        let result = read_manifest(&store, KS).await;
        result.err()
    });
    let joined = tokio::time::timeout(ASYNC_CASE_TIMEOUT, &mut handle).await;
    match joined {
        Ok(Ok(Some(error))) => {
            eprintln!("hostile manifest case {case_owned}: rejected with {error}")
        }
        Ok(Ok(None)) => panic!(
            "hostile case {case_owned} was ACCEPTED by read_manifest \
             (detail={detail_owned}{input_suffix_owned})"
        ),
        Ok(Err(join)) => panic!(
            "hostile case {case_owned} panicked: {join} \
             (detail={detail_owned}{input_suffix_owned})"
        ),
        Err(_) => {
            handle.abort();
            panic!(
                "hostile case {case_owned} TIMED OUT after {:?} — possible hang \
                 (detail={detail_owned}{input_suffix_owned})",
                ASYNC_CASE_TIMEOUT
            );
        }
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < ASYNC_CASE_TIMEOUT,
        "case {case_owned} took {elapsed:?} — exceeded the 30s hostile-input hang bound"
    );
}

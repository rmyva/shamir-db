//! Hostile-input tests for the persisted delta-chunk format
//! (`load.rs:581 decode_delta_chunk` -> bincode `MetaEnvelope<Vec<DeltaOp>>`).
//! Every refusal must be a typed `MetaError`; every acceptance must decode to
//! EXACTLY the seed ops. An acceptance with a different value, or of trailing
//! bytes, is a RED ORACLE: the production decoder has no checksum and its
//! envelope decode ignores trailing bytes (finding, see report).

#![cfg(test)]

use super::prng::XorShift;
use super::seed::{
    decode_delta, delta_chunk_seed, delta_offsets, ops_equal, seed_ops, KEYSPACE_DELTA,
};
use super::watchdog::{hex_head, run_case};
use crate::adapter::VectorAdapter;
use crate::hnsw_adapter::{HnswAdapter, HnswConfig};
use crate::snapshot::{replay_delta, DeltaOp, SnapshotError};
use bytes::Bytes;
use shamir_index_core::kind::VectorMetric;
use shamir_index_core::meta_envelope::{MetaEnvelope, MetaError};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use std::sync::Arc;

const PSEUDORANDOM_CASES: usize = 256;
const SUBSTITUTION_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// The only typed refusals the envelope decoder can produce here; anything
/// else (panic, hang, Ok-with-different-value) fails the test.
fn assert_typed_meta_error(error: MetaError, case: &str, input: &[u8]) {
    assert!(
        matches!(
            error,
            MetaError::Decode(_) | MetaError::BadMagic { .. } | MetaError::UnsupportedVersion(_)
        ),
        "typed refusal expected: case={case} got {error} input={}",
        hex_head(input)
    );
}

#[tokio::test]
async fn delta_seed_control_roundtrip_and_canonical_bytes() {
    let seed = seed_ops();
    let (_key, bytes) = delta_chunk_seed().await;
    let decoded = decode_delta(&bytes).expect("accepted seed control must decode");
    assert!(
        ops_equal(&seed, &decoded),
        "accepted seed control failed: writer/decoder roundtrip mismatch, input={}",
        hex_head(&bytes)
    );
    let envelope = MetaEnvelope::new(seed);
    let first = envelope.encode().expect("encode");
    let second = envelope.encode().expect("encode");
    assert_eq!(
        first, second,
        "encoder is not canonical for an identical envelope value"
    );
}

#[tokio::test]
async fn delta_every_proper_prefix_refuses_with_typed_error() {
    let (_key, bytes) = delta_chunk_seed().await;
    for end in 0..bytes.len() {
        let cut = &bytes[..end];
        let case = format!("prefix:{end}");
        let outcome = run_case(&case, cut, async { decode_delta(cut) }).await;
        match outcome {
            Ok(ops) => panic!(
                "truncated prefix accepted (decoder consumed a prefix as a value): case={case} ops={} input={}",
                ops.len(),
                hex_head(cut)
            ),
            Err(error) => assert_typed_meta_error(error, &case, cut),
        }
    }
    let outcome = decode_delta(&[]);
    let error = match outcome {
        Err(error) => error,
        Ok(_) => panic!("empty input must refuse"),
    };
    assert_typed_meta_error(error, "prefix:empty", &[]);
}

#[tokio::test]
async fn delta_byte_substitutions_refuse_or_decode_to_seed_exact() {
    let seed = seed_ops();
    let (_key, bytes) = delta_chunk_seed().await;
    let mut silent_offsets: Vec<(usize, u8)> = Vec::new();
    for offset in 0..bytes.len() {
        for replacement in SUBSTITUTION_BYTES {
            if bytes[offset] == replacement {
                continue;
            }
            let mut hostile = bytes.clone();
            hostile[offset] = replacement;
            let case = format!("sub:{offset}:{replacement:#04x}");
            let outcome = run_case(&case, &hostile, async { decode_delta(&hostile) }).await;
            match outcome {
                Ok(ops) => {
                    if !ops_equal(&seed, &ops) {
                        silent_offsets.push((offset, replacement));
                    }
                }
                Err(error) => assert_typed_meta_error(error, &case, &hostile),
            }
        }
    }
    // RED ORACLE / production finding: no checksum guards the delta chunk and
    // the envelope decode ignores trailing bytes, so payload-byte
    // substitutions decode SILENTLY into different ops that `replay_delta`
    // (load.rs:639) would apply unchanged. Finding citations:
    //   crates/index/shamir-index-core/src/model/meta/meta_envelope.rs:113
    //   (bincode::deserialize -> allow_trailing_bytes), bincode-1.3.3
    //   lib.rs:178-185; crates/index/shamir-vector/src/snapshot/load.rs:581-582
    //   (decode_delta_chunk, no integrity check on delta records).
    assert!(
        silent_offsets.is_empty(),
        "FINDING: decoder accepted mutations as silently-different values \
         (offset,byte)= silent_offsets={silent_offsets:?}"
    );
}

#[tokio::test]
async fn delta_inflated_declared_lengths_refuse_with_typed_error() {
    let seed = seed_ops();
    let (_key, bytes) = delta_chunk_seed().await;
    let offsets = delta_offsets(&bytes, &seed);
    let one_above = seed.len() as u64 + 1;
    for (label, off, declared) in [
        ("seq-len:one-above", offsets.seq_len, one_above),
        ("seq-len:u32max", offsets.seq_len, u64::from(u32::MAX)),
        ("seq-len:u64max", offsets.seq_len, u64::MAX),
        ("vec-len:one-above", offsets.first_vec_len, 3),
        ("vec-len:16", offsets.first_vec_len, 16),
        ("vec-len:u64max", offsets.first_vec_len, u64::MAX),
    ] {
        let mut hostile = bytes.clone();
        hostile[off..off + 8].copy_from_slice(&declared.to_le_bytes());
        let case = label.to_owned();
        let outcome = run_case(&case, &hostile, async { decode_delta(&hostile) }).await;
        match outcome {
            Ok(ops) => panic!(
                "inflated declared length accepted with a different value: case={case} ops={} input={}",
                ops.len(),
                hex_head(&hostile)
            ),
            Err(error) => assert_typed_meta_error(error, &case, &hostile),
        }
    }
}

#[tokio::test]
async fn delta_unknown_op_tag_refuses_with_typed_error() {
    let seed = seed_ops();
    let (_key, bytes) = delta_chunk_seed().await;
    let offsets = delta_offsets(&bytes, &seed);
    for tag in [2u32, u32::MAX] {
        let mut hostile = bytes.clone();
        hostile[offsets.first_tag..offsets.first_tag + 4].copy_from_slice(&tag.to_le_bytes());
        let case = format!("op-tag:{tag:#x}");
        let outcome = run_case(&case, &hostile, async { decode_delta(&hostile) }).await;
        match outcome {
            Ok(ops) => panic!(
                "unknown op tag accepted with a different value: case={case} ops={} input={}",
                ops.len(),
                hex_head(&hostile)
            ),
            Err(error) => assert_typed_meta_error(error, &case, &hostile),
        }
    }
}

/// RED ORACLE (deliberately failing in CI until the production decoder is
/// fixed): trailing bytes after the envelope are SILENTLY accepted because
/// `MetaEnvelope::open` uses `bincode::deserialize`, which decodes with
/// `allow_trailing_bytes` (meta_envelope.rs:113, bincode-1.3.3
/// lib.rs:178-185). The brief requires this to be a typed refusal; a red CI
/// is the evidence for the finding.
#[tokio::test]
async fn delta_trailing_bytes_refused() {
    let seed = seed_ops();
    let (_key, bytes) = delta_chunk_seed().await;
    for extra in [[0x00u8], [0xff]] {
        let mut hostile = bytes.clone();
        hostile.extend_from_slice(&extra);
        let case = format!("trailing:{:#04x}", extra[0]);
        let outcome = run_case(&case, &hostile, async { decode_delta(&hostile) }).await;
        match outcome {
            Ok(ops) => panic!(
                "FINDING (red oracle): trailing bytes silently accepted; decoder must refuse \
                 trailing data. case={case} seed_matches={} input={}",
                ops_equal(&seed, &ops),
                hex_head(&hostile)
            ),
            Err(error) => assert_typed_meta_error(error, &case, &hostile),
        }
    }
}

#[tokio::test]
async fn delta_pseudorandom_inputs_refuse_with_typed_error() {
    let seed = seed_ops();
    let (_key, bytes) = delta_chunk_seed().await;
    let mut rng = XorShift::new(0x5EED_1234_ABCD_0001);
    for n in 0..PSEUDORANDOM_CASES {
        let len = rng.next_u64() as usize % (bytes.len() + 65);
        let hostile = rng.pseudo_bytes(len);
        let case = format!("random:{n}");
        let outcome = run_case(&case, &hostile, async { decode_delta(&hostile) }).await;
        match outcome {
            Ok(ops) => assert!(
                ops_equal(&seed, &ops),
                "pseudorandom input accepted with a different value: case={case} input={}",
                hex_head(&hostile)
            ),
            Err(error) => assert_typed_meta_error(error, &case, &hostile),
        }
    }
}

/// A corrupt stored chunk must be a typed refusal, publish nothing into the
/// adapter, leave the stored bytes untouched, and leave another
/// non-corrupt delta record readable.
#[tokio::test]
async fn delta_corrupt_chunk_refused_state_preserved_sibling_readable() {
    let (key, bytes) = delta_chunk_seed().await;
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    store
        .set(key.clone(), Bytes::from(bytes.clone()))
        .await
        .unwrap();
    let sibling_ops = vec![DeltaOp::Upsert(super::seed::rid(7), vec![9.5, -1.25])];
    crate::snapshot::append_delta(&store, KEYSPACE_DELTA, 1, &sibling_ops)
        .await
        .unwrap();
    let mut hostile = bytes.clone();
    hostile[0] ^= 0xff;
    store
        .set(key.clone(), Bytes::from(hostile.clone()))
        .await
        .unwrap();
    let adapter = HnswAdapter::new(2, VectorMetric::L2, HnswConfig::default());
    let outcome = run_case(
        "replay:corrupt-chunk",
        &hostile,
        replay_delta(&store, KEYSPACE_DELTA, 0, &adapter),
    )
    .await;
    assert!(
        matches!(
            outcome,
            Err(SnapshotError::Corrupt(_)) | Err(SnapshotError::VersionMismatch(_))
        ),
        "corrupt delta chunk must be a typed refusal, got {outcome:?}"
    );
    assert_eq!(
        adapter.len(),
        0,
        "refused chunk must not publish any record into the adapter"
    );
    let stored = store.get(key).await.unwrap();
    assert_eq!(
        stored.as_ref(),
        hostile.as_slice(),
        "refusal must not mutate the stored chunk"
    );
    // The non-corrupt sibling record still decodes to its exact ops.
    let sibling_bytes = super::seed::delta_chunk_bytes(&store, KEYSPACE_DELTA, 1)
        .await
        .expect("sibling delta record must still be present");
    let decoded = decode_delta(&sibling_bytes).expect("sibling record must stay readable");
    assert!(
        ops_equal(&sibling_ops, &decoded),
        "sibling record decoded to a different value: input={}",
        hex_head(&sibling_bytes)
    );
}

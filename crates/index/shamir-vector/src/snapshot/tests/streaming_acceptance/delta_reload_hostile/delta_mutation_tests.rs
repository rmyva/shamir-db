//! Hostile-input tests for the persisted delta-chunk format
//! (`load.rs decode_delta_chunk` -> the `SVD1` framed postcard record, its own
//! dispatch generation independent of the snapshot layout version).
//! Every refusal must be a typed `SnapshotError`; every acceptance must decode
//! to EXACTLY the seed ops. The frame and payload are checksum-free, so a
//! payload-byte substitution can decode silently into different ops — that
//! behavior is pinned by the characterization test below. A record in the
//! REMOVED bincode framing is refused with `UnsupportedOldFormat`
//! (see `snapshot/tests/legacy_tests.rs`).

#![cfg(test)]

use super::prng::XorShift;
use super::seed::{
    decode_delta, delta_chunk_seed, delta_offsets, ops_equal, seed_ops, single_op_delta_seed,
    KEYSPACE_DELTA,
};
use super::watchdog::{hex_head, run_case};
use crate::adapter::VectorAdapter;
use crate::hnsw_adapter::{HnswAdapter, HnswConfig};
use crate::snapshot::load::encode_delta_chunk_for_test;
use crate::snapshot::{replay_delta, DeltaOp, SnapshotError};
use bytes::Bytes;
use shamir_index_core::kind::VectorMetric;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use std::sync::Arc;

const PSEUDORANDOM_CASES: usize = 256;
const SUBSTITUTION_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
/// `[magic: 4]` — bytes past this are the postcard payload.
const DELTA_HEADER_LEN: usize = 4;

/// The only typed refusals the record decoder can produce here; anything
/// else (panic, hang, Ok-with-different-value) fails the test.
fn assert_typed_refusal(error: SnapshotError, case: &str, input: &[u8]) {
    assert!(
        matches!(
            error,
            SnapshotError::Corrupt(_)
                | SnapshotError::VersionMismatch(_)
                | SnapshotError::UnsupportedOldFormat(_)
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
    let first = encode_delta_chunk_for_test(&seed);
    let second = encode_delta_chunk_for_test(&seed);
    assert_eq!(
        first, second,
        "encoder is not canonical for an identical delta-chunk value"
    );
    assert_eq!(
        &first[..],
        bytes.as_slice(),
        "the stored record is not what the writer's own framing produces"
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
            Err(error) => assert_typed_refusal(error, &case, cut),
        }
    }
    let outcome = decode_delta(&[]);
    let error = match outcome {
        Err(error) => error,
        Ok(_) => panic!("empty input must refuse"),
    };
    assert_typed_refusal(error, "prefix:empty", &[]);
}

#[tokio::test]
async fn delta_byte_substitutions_typed_refusal_or_pinned_decode() {
    let seed = seed_ops();
    let (_key, bytes) = delta_chunk_seed().await;
    // Header layout: [magic: 0..4][payload: 4..]. The record is checksum-free
    // and tag-less, so a substitution inside the payload region can be another
    // well-formed value: the decoder may accept it silently. That is the pinned
    // CURRENT behavior; only header-region mutations must refuse or decode to
    // the seed ops, and EVERY refusal must stay a typed `SnapshotError`.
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
                    if offset < DELTA_HEADER_LEN {
                        assert!(
                            ops_equal(&seed, &ops),
                            "header-region mutation decoded to a different value: \
                             case={case} input={}",
                            hex_head(&hostile)
                        );
                    }
                }
                Err(error) => assert_typed_refusal(error, &case, &hostile),
            }
        }
    }
}

/// Inflated declared lengths. Both varints are one byte wide in the one-op
/// seed (asserted by `delta_offsets`), so an in-place inflation stays a
/// well-formed record whose declared element counts exceed the bytes present —
/// the decoder must refuse it instead of allocating for the declared count.
/// The seed carries exactly ONE op so no inflated count can consume a later
/// field and turn the refusal into a shifted decode.
#[tokio::test]
async fn delta_inflated_declared_lengths_refuse_with_typed_error() {
    let (_key, bytes, seed) = single_op_delta_seed().await;
    let offsets = delta_offsets(&bytes, &seed);
    let one_above = seed.len() as u8 + 1;
    for (label, off, declared) in [
        ("seq-len:one-above", offsets.seq_len, one_above),
        ("seq-len:127", offsets.seq_len, 0x7f),
        ("vec-len:one-above", offsets.first_vec_len, 3),
        ("vec-len:16", offsets.first_vec_len, 16),
        ("vec-len:127", offsets.first_vec_len, 0x7f),
    ] {
        let mut hostile = bytes.clone();
        hostile[off] = declared;
        let case = label.to_owned();
        let outcome = run_case(&case, &hostile, async { decode_delta(&hostile) }).await;
        match outcome {
            Ok(ops) => panic!(
                "inflated declared length accepted with a different value: case={case} ops={} input={}",
                ops.len(),
                hex_head(&hostile)
            ),
            Err(error) => assert_typed_refusal(error, &case, &hostile),
        }
    }
}

#[tokio::test]
async fn delta_unknown_op_tag_refuses_with_typed_error() {
    let seed = seed_ops();
    let (_key, bytes) = delta_chunk_seed().await;
    let offsets = delta_offsets(&bytes, &seed);
    for tag in [2u8, 0x7f] {
        let mut hostile = bytes.clone();
        hostile[offsets.first_tag] = tag;
        let case = format!("op-tag:{tag:#04x}");
        let outcome = run_case(&case, &hostile, async { decode_delta(&hostile) }).await;
        match outcome {
            Ok(ops) => panic!(
                "unknown op tag accepted with a different value: case={case} ops={} input={}",
                ops.len(),
                hex_head(&hostile)
            ),
            Err(error) => assert_typed_refusal(error, &case, &hostile),
        }
    }
}

/// Trailing bytes after a complete record must be a typed refusal: the strict
/// postcard helper rejects a non-empty remainder after the value
/// (`shamir-types/src/codecs/basic/postcard.rs`), matching the strict behavior
/// the hostile-input oracle requires.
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
                "trailing bytes must be refused by the decoder; \
                 case={case} seed_matches={} input={}",
                ops_equal(&seed, &ops),
                hex_head(&hostile)
            ),
            Err(error) => assert_typed_refusal(error, &case, &hostile),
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
            Err(error) => assert_typed_refusal(error, &case, &hostile),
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

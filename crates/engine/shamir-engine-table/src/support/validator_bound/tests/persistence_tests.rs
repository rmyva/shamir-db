//! Durable format of the per-table validator bindings
//! (`__meta__/validators`): save/load round-trip, the pinned framing, and the
//! refusal of a record written before the Postcard envelope existed.
//!
//! The persisted record is `[envelope magic "SDP1"][version u16 LE]
//! [written_at_nanos u64 LE][postcard payload]` (see
//! `shamir_engine_repo::meta::MetaEnvelope`); the payload bytes below come from
//! the REAL encoder, the header bytes from the envelope's own pinned framing.

use super::super::persistence::{load_validators_metadata, save_validators_metadata};
use shamir_engine_repo::meta::{
    MetaEnvelope, MetaError, MetaKey, ENVELOPE_MAGIC, ENVELOPE_VERSION,
};
use shamir_engine_validator::validator::{PersistedValidators, ValidatorBinding, WriteOp};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_types::types::record_id::RecordId;
use smallvec::smallvec;
use std::fmt::Write as _;
use std::sync::Arc;

/// Magic of the RETIRED envelope generation. A record still carrying it is a
/// typed old-format refusal, never a decode attempt.
const RETIRED_ENVELOPE_MAGIC: [u8; 4] = *b"SDB2";

/// Header width of the record: magic (4) + version `u16` (2) +
/// `written_at_nanos` `u64` (8).
const ENVELOPE_HEADER_LEN: usize = 4 + 2 + 8;

fn validators_key() -> RecordKey {
    RecordKey::from_slice(MetaKey::Validators.as_record_id().as_bytes())
}

fn sample_bindings() -> Vec<ValidatorBinding> {
    vec![
        ValidatorBinding {
            validator_id: RecordId::system("val_a"),
            ops: smallvec![WriteOp::Insert, WriteOp::Update],
            priority: 1000,
        },
        ValidatorBinding {
            validator_id: RecordId::system("val_b"),
            ops: smallvec![WriteOp::Delete],
            priority: 5000,
        },
    ]
}

/// Bounded hex so a format drift is readable from the CI log alone.
fn bounded_hex(bytes: &[u8]) -> String {
    let head = &bytes[..bytes.len().min(48)];
    let mut out = String::with_capacity(head.len() * 3 + 16);
    for (index, byte) in head.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        write!(out, "{byte:02x}").expect("writing to a String cannot fail");
    }
    if bytes.len() > head.len() {
        write!(out, " ... ({} bytes total)", bytes.len()).expect("writing to a String cannot fail");
    }
    out
}

/// Byte comparison naming the first differing offset and printing both sides.
fn assert_same_bytes(label: &str, actual: &[u8], expected: &[u8]) {
    let first_diff = actual
        .iter()
        .zip(expected.iter())
        .position(|(actual_byte, expected_byte)| actual_byte != expected_byte)
        .or(if actual.len() == expected.len() {
            None
        } else {
            Some(actual.len().min(expected.len()))
        });
    assert!(
        first_diff.is_none(),
        "{label}: bytes differ at offset {first_diff:?}\n  \
         actual   ({} bytes): {}\n  \
         expected ({} bytes): {}",
        actual.len(),
        bounded_hex(actual),
        expected.len(),
        bounded_hex(expected),
    );
}

#[tokio::test]
async fn round_trip_save_load() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let bindings = sample_bindings();

    save_validators_metadata(&bindings, &store).await.unwrap();
    let loaded = load_validators_metadata(&store).await.unwrap().unwrap();

    assert_eq!(loaded.bindings.len(), 2);
    assert_eq!(loaded.bindings[0].validator_id, RecordId::system("val_a"));
    assert_eq!(
        loaded.bindings[0].ops.as_slice(),
        &[WriteOp::Insert, WriteOp::Update]
    );
    assert_eq!(loaded.bindings[0].priority, 1000);
    assert_eq!(loaded.bindings[1].validator_id, RecordId::system("val_b"));
    assert_eq!(loaded.bindings[1].ops.as_slice(), &[WriteOp::Delete]);
    assert_eq!(loaded.bindings[1].priority, 5000);
}

#[tokio::test]
async fn round_trip_empty() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    save_validators_metadata(&[], &store).await.unwrap();
    let loaded = load_validators_metadata(&store).await.unwrap().unwrap();
    assert!(loaded.bindings.is_empty());
}

#[tokio::test]
async fn load_missing_returns_none() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let loaded = load_validators_metadata(&store).await.unwrap();
    assert!(loaded.is_none());
}

/// The stored record is the envelope framing over the payload the real encoder
/// produces for the same bindings — pinned structurally (magic, version,
/// stored timestamp) and by payload bytes, never by hand-typed hex.
#[tokio::test]
async fn stored_record_is_the_envelope_framing_over_the_encoder_payload() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let bindings = sample_bindings();
    save_validators_metadata(&bindings, &store).await.unwrap();

    let stored = store.get(validators_key()).await.unwrap();

    let payload_value = PersistedValidators {
        bindings: sample_bindings(),
    };
    let payload =
        shamir_types::codecs::basic::postcard::to_bytes(&payload_value).expect("payload encodes");

    assert_same_bytes("magic", &stored[..4], &ENVELOPE_MAGIC);
    assert_same_bytes("version", &stored[4..6], &ENVELOPE_VERSION.to_le_bytes());
    // The stored timestamp is whatever the save stamped; only its width and the
    // framing that follows it are pinned.
    assert_eq!(
        stored.len(),
        ENVELOPE_HEADER_LEN + payload.len(),
        "record must be the {ENVELOPE_HEADER_LEN}-byte header plus the encoder payload; \
         stored {}",
        bounded_hex(&stored)
    );
    assert_same_bytes("payload", &stored[ENVELOPE_HEADER_LEN..], &payload);
}

/// A record written before the Postcard envelope existed carries the retired
/// magic and must be refused with a typed old-format error, never decoded.
#[tokio::test]
async fn retired_envelope_record_is_refused() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let payload = shamir_types::codecs::basic::postcard::to_bytes(&PersistedValidators {
        bindings: sample_bindings(),
    })
    .expect("payload encodes");

    let mut legacy = Vec::with_capacity(ENVELOPE_HEADER_LEN + payload.len());
    legacy.extend_from_slice(&RETIRED_ENVELOPE_MAGIC);
    legacy.extend_from_slice(&ENVELOPE_VERSION.to_le_bytes());
    legacy.extend_from_slice(&0u64.to_le_bytes());
    legacy.extend_from_slice(&payload);

    match MetaEnvelope::<PersistedValidators>::open(&legacy) {
        Err(MetaError::OldFormat { .. }) => {}
        Err(other) => panic!("expected an old-format refusal, got {other}"),
        Ok(_) => panic!("a retired record was ACCEPTED"),
    }

    store
        .set(validators_key(), bytes::Bytes::from(legacy))
        .await
        .unwrap();
    let err = load_validators_metadata(&store)
        .await
        .expect_err("a retired record must be refused through the loader too");
    assert!(
        matches!(err, DbError::Internal(_)),
        "the loader maps a codec refusal to DbError::Internal, got {err:?}"
    );
}

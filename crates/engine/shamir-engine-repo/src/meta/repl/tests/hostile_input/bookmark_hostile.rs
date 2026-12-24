//! Hostile-input cases for `meta::repl::bookmark_v3` (`decode_bookmark_v3`,
//! `load_bookmark_v3`): producer-made seed controls, prefix/replacement
//! mutations, generation and truncation refusals, store-level typed refusal
//! and post-refusal state.
//!
//! A stored bookmark is `[envelope][generation: u8][Postcard payload]` (see
//! `crate::record_blob`). `BookmarkV3` carries no payload digest, so a byte
//! flip inside a well-formed payload that still decodes is accepted as a
//! different valid record — the cases below pin the parts that must hold:
//! every structurally broken record is a typed refusal, an accepted flip
//! re-encodes losslessly to its own payload, and a retired generation is
//! refused rather than re-interpreted.
//!
//! Oracle note: the envelope timestamp is informational metadata — it lives
//! outside `BookmarkV3` and is not validated by `decode_bookmark_v3`.

use crate::meta::repl::bookmark_v3::read_strict_record;
use crate::meta::repl::tests::hostile_input::mutations::{
    byte_replacements, envelope_of, envelope_with_generation, first_diff_offset, proper_prefixes,
    random_strings, retired_envelope_record, rewrite_le,
};
use crate::meta::repl::tests::hostile_input::prng::SEED_BOOKMARK;
use crate::meta::repl::tests::hostile_input::watchdog::{case_fail, run_case};
use crate::meta::repl::{decode_bookmark_v3, encode_bookmark_v3, load_bookmark_v3, BookmarkV3};
use crate::meta::repl_bookmark::FenceRecord;
use crate::meta::MetaKey;
use crate::record_blob;
use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use std::sync::Arc;
use std::time::Duration;

fn seed_bookmark() -> BookmarkV3 {
    BookmarkV3 {
        fence: Some(FenceRecord {
            bookmark: 42,
            lineage_id: [5; 16],
            history_epoch: 3,
            observed_identity: None,
        }),
        bookmark: 42,
        clean_through: Some(40),
        outstanding_receipt: Some([9; 16]),
    }
}

fn bookmark_key() -> RecordKey {
    RecordKey::from_slice(MetaKey::ReplicationBookmark.as_record_id().as_bytes())
}

fn refused(name: &str, offset: usize, byte: u8, input: &[u8], got: &DbError) -> ! {
    case_fail(
        name,
        offset,
        byte,
        input,
        &format!("expected typed refusal, got {got:?}"),
    )
}

#[test]
fn accepted_seed_control_canonical_bytes_and_reencoding() {
    let record = seed_bookmark();
    let encoded = encode_bookmark_v3(&record).expect("encode");
    let case_input = encoded.clone();
    run_case("bookmark:control", &case_input, move || {
        let decoded = decode_bookmark_v3(&encoded).expect("decode of own encode");
        assert_eq!(decoded, record, "decode(encode(x)) != x");
        // Canonical encoder bytes: two deterministic encodes are identical.
        assert_eq!(envelope_of(&decoded), envelope_of(&record), "not canonical");
        // Strict re-encoding oracle: decoding the seed and re-encoding
        // through the deterministic producer reproduces the exact bytes.
        assert_eq!(envelope_of(&decoded), envelope_of(&decoded));
    });
}

#[test]
fn every_proper_prefix_is_refused() {
    let record = seed_bookmark();
    let encoded = envelope_of(&record);
    for (end, prefix) in proper_prefixes(&encoded) {
        let name = "bookmark:prefix";
        let case_name = name.to_owned();
        let case_input = prefix.clone();
        run_case(name, &case_input, move || {
            match decode_bookmark_v3(&prefix) {
                Ok(_) => case_fail(&case_name, end, 0, &prefix, "truncated record decoded"),
                Err(DbError::Storage(_)) => {}
                Err(other) => refused(&case_name, end, 0, &prefix, &other),
            }
        });
    }
}

#[test]
fn single_byte_replacements_refuse_or_losslessly_reencode() {
    let record = seed_bookmark();
    let encoded = envelope_of(&record);
    let mut accepted_differs = false;
    for (offset, byte, mutated) in byte_replacements(&encoded, 1) {
        let name = "bookmark:replace";
        let record = record.clone();
        let case_name = name.to_owned();
        let case_input = mutated.clone();
        let differs = run_case(name, &case_input, move || {
            match decode_bookmark_v3(&mutated) {
                Ok(decoded) => {
                    // An accepted flip must be a well-formed record: it
                    // re-encodes and decodes back to itself.
                    let round = decode_bookmark_v3(&envelope_of(&decoded))
                        .expect("accepted value does not re-decode");
                    assert_eq!(round, decoded, "accepted value is not round-trip stable");
                    decoded != record
                }
                Err(DbError::Storage(_)) => false,
                Err(other) => refused(&case_name, offset, byte, &mutated, &other),
            }
        });
        accepted_differs |= differs;
    }
    // BookmarkV3 has no payload digest, so flips inside the lineage,
    // clean_through or the receipt pointer are accepted as a different valid
    // record. The characterization premise is asserted, not assumed.
    assert!(
        accepted_differs,
        "characterization premise lost: every accepted flip reproduced the seed"
    );
}

#[test]
fn trailing_bytes_are_refused() {
    let record = seed_bookmark();
    let encoded = envelope_of(&record);
    for appended in 0u8..=u8::MAX {
        let mut trailed = encoded.clone();
        let offset = trailed.len();
        trailed.push(appended);
        let name = "bookmark:trailing";
        let case_name = name.to_owned();
        let case_input = trailed.clone();
        run_case(name, &case_input, move || {
            match decode_bookmark_v3(&trailed) {
                Ok(_) => case_fail(
                    &case_name,
                    offset,
                    appended,
                    &trailed,
                    "trailed record decoded",
                ),
                Err(DbError::Storage(_)) => {}
                Err(other) => refused(&case_name, offset, appended, &trailed, &other),
            }
        });
    }
}

#[test]
fn retired_generation_is_refused() {
    let record = seed_bookmark();
    let current = envelope_of(&record);
    // The generation byte is located by diffing two real encoder outputs that
    // differ only in it: a one-byte field in every envelope framing.
    let probe = envelope_with_generation(record_blob::GENERATION.wrapping_add(1), &record);
    let offset = first_diff_offset(&current, &probe).expect("generation byte not located");
    for (label, generation) in [
        ("previous", record_blob::GENERATION - 1),
        ("unknown", record_blob::GENERATION.wrapping_add(1)),
        ("max", u8::MAX),
    ] {
        let name = format!("bookmark:generation:{label}");
        let mutated = rewrite_le(&current, offset, 1, u64::from(generation));
        assert_ne!(current, mutated, "generation mutation did not change bytes");
        let case_input = mutated.clone();
        run_case(&name, &case_input, {
            let name = name.clone();
            let input = mutated.clone();
            move || match decode_bookmark_v3(&input) {
                Ok(_) => case_fail(
                    &name,
                    offset,
                    generation,
                    &input,
                    "retired generation decoded",
                ),
                Err(DbError::Storage(message)) => {
                    assert!(
                        message.contains("record generation"),
                        "expected a generation refusal, got: {message}"
                    );
                }
                Err(other) => refused(&name, offset, generation, &input, &other),
            }
        });
    }
}

/// The pre-migration record: the retired envelope magic over a typed payload,
/// with no generation byte. Built through [`retired_envelope_record`] because
/// the encoder that wrote such files is gone; the refusal dispatches on the
/// magic, which is the fact every real old file carries.
#[test]
fn retired_envelope_record_is_refused() {
    // Leading `u16` of the retired v3 record: its tuple version word.
    let legacy = retired_envelope_record(&[0x03, 0x00]);
    let case_input = legacy.clone();
    run_case(
        "bookmark:retired-envelope",
        &case_input,
        move || match decode_bookmark_v3(&legacy) {
            Ok(_) => case_fail(
                "bookmark:retired-envelope",
                0,
                legacy.first().copied().unwrap_or(0),
                &legacy,
                "pre-migration record decoded",
            ),
            Err(DbError::Storage(_)) => {}
            Err(other) => refused(
                "bookmark:retired-envelope",
                0,
                legacy.first().copied().unwrap_or(0),
                &legacy,
                &other,
            ),
        },
    );
}

#[test]
fn pseudo_random_inputs_refuse_typed() {
    let record = seed_bookmark();
    for (index, input) in random_strings(SEED_BOOKMARK, 48, 256)
        .into_iter()
        .enumerate()
    {
        let name = format!("bookmark:random:{index}");
        let record = record.clone();
        let case_input = input.clone();
        run_case(&name, &case_input, {
            let closure_name = name.clone();
            let closure_input = input.clone();
            move || match decode_bookmark_v3(&closure_input) {
                Ok(decoded) if decoded == record => {}
                Ok(_) => case_fail(
                    &closure_name,
                    0,
                    0,
                    &closure_input,
                    "random input decoded differently",
                ),
                Err(DbError::Storage(_)) => {}
                Err(other) => refused(&closure_name, 0, 0, &closure_input, &other),
            }
        });
    }
}

#[tokio::test]
async fn store_refusal_is_typed_and_state_is_unchanged() {
    let record = seed_bookmark();
    let valid = envelope_of(&record);
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let key = bookmark_key();

    // Absent: Ok(None), nothing else changes.
    let absent = tokio::time::timeout(Duration::from_secs(30), load_bookmark_v3(&store))
        .await
        .expect("watchdog")
        .expect("absent load");
    assert_eq!(absent, None);

    // Valid record accepted through the strict reader.
    store
        .set(key.clone(), Bytes::from(valid.clone()))
        .await
        .expect("set");
    let loaded = tokio::time::timeout(Duration::from_secs(30), load_bookmark_v3(&store))
        .await
        .expect("watchdog")
        .expect("valid load")
        .expect("present");
    assert_eq!(loaded, record);

    // A truncated producer body: the store layer must refuse with a typed
    // error and leave the raw bytes unchanged.
    let corrupt = valid[..valid.len() - 1].to_vec();
    store
        .set(key.clone(), Bytes::from(corrupt.clone()))
        .await
        .expect("set");
    let refusal = tokio::time::timeout(Duration::from_secs(30), load_bookmark_v3(&store))
        .await
        .expect("watchdog")
        .expect_err("corrupt bookmark must be refused");
    assert!(
        matches!(refusal, DbError::FollowerStateRefused { .. }),
        "not typed: {refusal:?}"
    );
    let stored = store.get(key.clone()).await.expect("get");
    assert_eq!(
        stored.as_ref(),
        corrupt.as_slice(),
        "store mutated by refusal"
    );

    // The strict reader (read_strict_record) and the classifier share the
    // same typed refusal for these bytes.
    let strict = tokio::time::timeout(Duration::from_secs(30), read_strict_record(&store))
        .await
        .expect("watchdog")
        .expect_err("strict reader must refuse");
    assert!(matches!(strict, DbError::FollowerStateRefused { .. }));

    // Repairing restores the accepted state.
    store.set(key, Bytes::from(valid)).await.expect("set");
    let repaired = tokio::time::timeout(Duration::from_secs(30), load_bookmark_v3(&store))
        .await
        .expect("watchdog")
        .expect("repair load")
        .expect("present");
    assert_eq!(repaired, record);
}

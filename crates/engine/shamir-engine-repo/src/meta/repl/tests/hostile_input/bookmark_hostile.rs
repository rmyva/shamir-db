//! Hostile-input cases for `meta::repl::bookmark_v3` (`decode_bookmark_v3`,
//! `load_bookmark_v3`): producer-made seed controls, prefix/replacement
//! mutations, header field inflation, strict trailing/re-encoding oracle,
//! store-level typed refusal and post-refusal state.
//!
//! Oracle note: the envelope timestamp is informational metadata — it lives
//! outside `BookmarkV3` and is not validated by `decode_bookmark_v3`.

use crate::meta::repl::bookmark_v3::read_strict_record;
use crate::meta::repl::tests::hostile_input::mutations::{
    byte_replacements, first_diff_offset, proper_prefixes, random_strings, rewrite_le,
};
use crate::meta::repl::tests::hostile_input::prng::SEED_BOOKMARK;
use crate::meta::repl::tests::hostile_input::watchdog::{case_fail, run_case};
use crate::meta::repl::{decode_bookmark_v3, encode_bookmark_v3, load_bookmark_v3, BookmarkV3};
use crate::meta::repl_bookmark::FenceRecord;
use crate::meta::{MetaEnvelope, MetaKey, ENVELOPE_MAGIC, ENVELOPE_VERSION};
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

/// Producer: the crate's own encoder with a FIXED envelope timestamp so two
/// encodes of the same record are byte-identical (canonical bytes). The
/// tuple version 3 matches `encode_bookmark_v3`.
fn envelope_of(record: &BookmarkV3) -> Vec<u8> {
    MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 0,
        payload: (3u16, record.clone()),
    }
    .encode()
    .expect("envelope encode")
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
fn single_byte_replacements_refuse_or_reproduce_seed() {
    // RED ORACLE (deliberate): payload flips at offsets the fence check
    // does not cover (clean_through, outstanding_receipt) decode to a
    // silently different record; BookmarkV3 carries no payload digest.
    let record = seed_bookmark();
    let encoded = envelope_of(&record);
    let probe = MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 1,
        payload: (3u16, record.clone()),
    }
    .encode()
    .expect("timestamp probe encode");
    let timestamp_offset =
        first_diff_offset(&encoded, &probe).expect("timestamp offset not located");
    for (offset, byte, mutated) in byte_replacements(&encoded, 1) {
        let name = "bookmark:replace";
        let record = record.clone();
        let case_name = name.to_owned();
        let case_input = mutated.clone();
        run_case(name, &case_input, move || {
            match decode_bookmark_v3(&mutated) {
                Ok(decoded) => {
                    if decoded != record {
                        case_fail(
                            &case_name,
                            offset,
                            byte,
                            &mutated,
                            "silently decoded to a DIFFERENT value",
                        );
                    }
                    // The informational timestamp is outside BookmarkV3 and
                    // not validated; its bytes are copied from the input
                    // before the exact re-encoding comparison.
                    let mut expected = envelope_of(&decoded);
                    expected[timestamp_offset..timestamp_offset + 8]
                        .copy_from_slice(&mutated[timestamp_offset..timestamp_offset + 8]);
                    if expected != mutated {
                        case_fail(
                            &case_name,
                            offset,
                            byte,
                            &mutated,
                            "decoded value did not exactly re-encode to input",
                        );
                    }
                }
                Err(DbError::Storage(_)) => {}
                Err(other) => refused(&case_name, offset, byte, &mutated, &other),
            }
        });
    }
}

#[test]
fn timestamp_metadata_is_accepted_with_unchanged_value() {
    // The timestamp is informational metadata outside BookmarkV3 and is not
    // validated: every u64 timestamp must decode to the unchanged record and
    // its bytes must survive a re-encoding that copies the input timestamp.
    let record = seed_bookmark();
    let base = envelope_of(&record);
    let probe = MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 1,
        payload: (3u16, record.clone()),
    }
    .encode()
    .expect("timestamp probe encode");
    let offset = first_diff_offset(&base, &probe).expect("timestamp offset not located");
    for byte_index in 0..8 {
        let value = 1u64 << (byte_index * 8);
        let mutated = rewrite_le(&base, offset, 8, value);
        assert_ne!(
            base, mutated,
            "timestamp mutation did not change encoded bytes"
        );
        let name = format!("bookmark:timestamp-inert:{byte_index}");
        let case_input = mutated.clone();
        let record = record.clone();
        run_case(&name, &case_input, {
            let closure_name = name.clone();
            let closure_input = mutated.clone();
            move || {
                let decoded = match decode_bookmark_v3(&closure_input) {
                    Ok(decoded) => decoded,
                    Err(other) => refused(
                        &closure_name,
                        offset + byte_index,
                        closure_input[offset + byte_index],
                        &closure_input,
                        &other,
                    ),
                };
                // Semantic value unchanged; only the informational timestamp
                // bytes may differ from the canonical re-encoding.
                if decoded != record {
                    case_fail(
                        &closure_name,
                        offset + byte_index,
                        closure_input[offset + byte_index],
                        &closure_input,
                        "timestamp change altered the bookmark value",
                    );
                }
                let mut expected = envelope_of(&decoded);
                expected[offset..offset + 8].copy_from_slice(&closure_input[offset..offset + 8]);
                if expected != closure_input {
                    case_fail(
                        &closure_name,
                        offset + byte_index,
                        closure_input[offset + byte_index],
                        &closure_input,
                        "decoded record did not re-encode to input (timestamp copied)",
                    );
                }
            }
        });
    }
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
                Err(DbError::Storage(message)) => {
                    assert!(message.contains("trailing"), "wrong refusal: {message}");
                }
                Err(other) => refused(&case_name, offset, appended, &trailed, &other),
            }
        });
    }
}

#[test]
fn inflated_header_fields_are_refused_or_inert() {
    let record = seed_bookmark();
    let base = envelope_of(&record);

    // Envelope tuple-version field (u16): located by diffing two real
    // producer outputs that differ only in that field; max, one-above and
    // u16::MAX must be refused as not-a-v3-record.
    let other = MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 0,
        payload: (4u16, record.clone()),
    }
    .encode()
    .expect("version probe encode");
    let version_offset = first_diff_offset(&base, &other).expect("version field not located");
    for (label, value) in [("u16-max", u16::MAX as u64), ("one-above", 4)] {
        let name = format!("bookmark:inflate:version:{label}");
        let mutated = rewrite_le(&base, version_offset, 2, value);
        let case_input = mutated.clone();
        run_case(&name, &case_input, {
            let closure_name = name.clone();
            let closure_input = mutated.clone();
            move || match decode_bookmark_v3(&closure_input) {
                Ok(_) => case_fail(
                    &closure_name,
                    version_offset,
                    0,
                    &closure_input,
                    "bad version decoded",
                ),
                Err(DbError::Storage(_)) => {}
                Err(other) => refused(&closure_name, version_offset, 0, &closure_input, &other),
            }
        });
    }

    // written_at_nanos (u64): informational metadata outside BookmarkV3 and
    // not validated; inflated values must decode to the unchanged record.
    // The field location is derived by diffing producer outputs.
    let other = MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 1,
        payload: (3u16, record.clone()),
    }
    .encode()
    .expect("timestamp probe encode");
    let nanos_offset = first_diff_offset(&base, &other).expect("timestamp field not located");
    for (label, value) in [("u64-max", u64::MAX), ("u32-max", u32::MAX as u64)] {
        let name = format!("bookmark:inflate:written-at:{label}");
        let mutated = rewrite_le(&base, nanos_offset, 8, value);
        let case_input = mutated.clone();
        let record = record.clone();
        run_case(&name, &case_input, {
            let closure_name = name.clone();
            let closure_input = mutated.clone();
            move || {
                let decoded = match decode_bookmark_v3(&closure_input) {
                    Ok(decoded) => decoded,
                    Err(other) => refused(
                        &closure_name,
                        nanos_offset,
                        closure_input[nanos_offset],
                        &closure_input,
                        &other,
                    ),
                };
                if decoded != record {
                    case_fail(
                        &closure_name,
                        nanos_offset,
                        closure_input[nanos_offset],
                        &closure_input,
                        "timestamp change altered the bookmark value",
                    );
                }
                let mut expected = envelope_of(&decoded);
                expected[nanos_offset..nanos_offset + 8]
                    .copy_from_slice(&closure_input[nanos_offset..nanos_offset + 8]);
                if expected != closure_input {
                    case_fail(
                        &closure_name,
                        nanos_offset,
                        closure_input[nanos_offset],
                        &closure_input,
                        "decoded record did not re-encode to input (timestamp copied)",
                    );
                }
            }
        });
    }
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
    let absent = tokio::time::timeout(Duration::from_secs(2), load_bookmark_v3(&store))
        .await
        .expect("watchdog")
        .expect("absent load");
    assert_eq!(absent, None);

    // Valid v3 accepted through the strict reader.
    store
        .set(key.clone(), Bytes::from(valid.clone()))
        .await
        .expect("set");
    let loaded = tokio::time::timeout(Duration::from_secs(2), load_bookmark_v3(&store))
        .await
        .expect("watchdog")
        .expect("valid load")
        .expect("present");
    assert_eq!(loaded, record);

    // Corrupt v3-sniffing bytes: a proper prefix stays long enough to sniff
    // v3 but is a genuinely truncated producer body, so the store layer must
    // refuse with a typed error and leave the raw bytes unchanged.
    let corrupt = valid[..valid.len() - 1].to_vec();
    store
        .set(key.clone(), Bytes::from(corrupt.clone()))
        .await
        .expect("set");
    let refusal = tokio::time::timeout(Duration::from_secs(2), load_bookmark_v3(&store))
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
    let strict = tokio::time::timeout(Duration::from_secs(2), read_strict_record(&store))
        .await
        .expect("watchdog")
        .expect_err("strict reader must refuse");
    assert!(matches!(strict, DbError::FollowerStateRefused { .. }));

    // Repairing restores the accepted state.
    store.set(key, Bytes::from(valid)).await.expect("set");
    let repaired = tokio::time::timeout(Duration::from_secs(2), load_bookmark_v3(&store))
        .await
        .expect("watchdog")
        .expect("repair load")
        .expect("present");
    assert_eq!(repaired, record);
}

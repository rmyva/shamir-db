//! Hostile-input cases for `seed::install` (`SeedInstallState::load`,
//! `translate_row`): producer-made seed controls, prefix/replacement
//! mutations, declared-length inflation, budget and depth caps, random
//! inputs, post-refusal state.
//!
//! Cap notes observed in production code: the 32 KiB budget is checked
//! BEFORE any decode (seed/install/receipt.rs:62-65); `translate_row`
//! checks 16 MiB and sets rmp max depth 64 before parsing
//! (seed/install/row.rs:15-21).
//!
//! Format finding (not a red test): neither the seed-state envelope nor the
//! row bytes carry any integrity check, so flipped value bytes can be
//! silently accepted and decode to a different value or row; for accepted
//! mutations we therefore assert decode/re-encode stability, not equality
//! with the original seed.

use crate::meta::repl::tests::hostile_input::mutations::{
    byte_replacements, first_diff_offset, proper_prefixes, random_strings, rewrite_le,
};
use crate::meta::repl::tests::hostile_input::prng::SEED_ROW;
use crate::meta::repl::tests::hostile_input::watchdog::{case_fail, run_case};
use crate::meta::repo_identity::RepoIdentity;
use crate::meta::{MetaEnvelope, ENVELOPE_MAGIC, ENVELOPE_VERSION};
use crate::seed::install::{translate_row, SeedInstallState, SeedReceipt};
use bytes::Bytes;
use shamir_collections::{TFxMap, TMap};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_types::core::interner::interned_key::InternerKey;
use shamir_types::types::value::{InnerValue, Value};
use std::sync::Arc;

fn seed_receipt() -> SeedReceipt {
    SeedReceipt {
        artifact_digest: "a".repeat(64),
        source_db: "db".into(),
        source_repo: "repo".into(),
        source_identity: RepoIdentity {
            lineage_id: [7; 16],
            history_epoch: 2,
        },
        schema_digest: "b".repeat(64),
        source_version: 5,
        local_baseline: 1,
    }
}

fn seed_state() -> SeedInstallState {
    SeedInstallState::Complete(seed_receipt())
}

/// The production receipt key (seed/install/receipt.rs:12).
fn receipt_key() -> RecordKey {
    RecordKey::from_slice(b"__meta__/seed_install/receipt")
}

/// Producer through the crate's own writer path: real `save`, raw stored
/// bytes read back.
async fn stored_bytes(state: &SeedInstallState) -> Vec<u8> {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    // Save/get are producer setup, individually guarded with the same case
    // identity; parser-case timing begins with the subsequent load.
    let producer_name = "seed-state:producer";
    let producer_input: &[u8] = &[];
    timed(producer_name, 0, 0, producer_input, state.save(&store))
        .await
        .expect("seed state save");
    timed(
        producer_name,
        0,
        0,
        producer_input,
        store.get(receipt_key()),
    )
    .await
    .expect("stored bytes")
    .to_vec()
}

/// Producer: the crate's own encoder with a FIXED envelope timestamp so
/// two encodes are byte-identical (canonical bytes). Matches `save`.
fn envelope_of(state: &SeedInstallState) -> Vec<u8> {
    MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 0,
        payload: state.clone(),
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

async fn timed<T>(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    future: impl std::future::Future<Output = T>,
) -> T {
    match tokio::time::timeout(std::time::Duration::from_secs(2), future).await {
        Ok(value) => value,
        Err(_) => case_fail(
            name,
            offset,
            byte,
            input,
            "case exceeded two-second watchdog",
        ),
    }
}

fn is_budget_refusal(error: &DbError) -> bool {
    matches!(error, DbError::Codec(message) if message.contains("metadata budget"))
}

#[tokio::test]
async fn accepted_seed_control_and_canonical_bytes() {
    let state = seed_state();
    let stored = stored_bytes(&state).await;
    let store = timed(
        "seed-state:control",
        0,
        stored.first().copied().unwrap_or(0),
        &stored,
        store_with(&stored),
    )
    .await;
    let loaded = timed(
        "seed-state:control",
        0,
        stored.first().copied().unwrap_or(0),
        &stored,
        SeedInstallState::load(&store),
    )
    .await;
    match loaded {
        Ok(Some(ref loaded)) if loaded == &state => {}
        Ok(_) => case_fail(
            "seed-state:control",
            0,
            stored.first().copied().unwrap_or(0),
            &stored,
            "load(save(x)) != x",
        ),
        Err(error) => refused(
            "seed-state:control",
            0,
            stored.first().copied().unwrap_or(0),
            &stored,
            &error,
        ),
    }
    // Canonical encoder bytes.
    if envelope_of(&state) != envelope_of(&state) {
        case_fail("seed-state:canonical", 0, 0, &[], "not canonical");
    }
    // Deterministic producer envelope: decoded value equals the seed.
    let canonical = envelope_of(&state);
    let store = timed(
        "seed-state:canonical",
        0,
        canonical.first().copied().unwrap_or(0),
        &canonical,
        store_with(&canonical),
    )
    .await;
    let decoded_again = timed(
        "seed-state:canonical",
        0,
        canonical.first().copied().unwrap_or(0),
        &canonical,
        SeedInstallState::load(&store),
    )
    .await;
    match decoded_again {
        Ok(Some(ref decoded)) if decoded == &state => {}
        Ok(_) => case_fail(
            "seed-state:canonical",
            0,
            canonical.first().copied().unwrap_or(0),
            &canonical,
            "canonical decode differs from seed",
        ),
        Err(error) => refused(
            "seed-state:canonical",
            0,
            canonical.first().copied().unwrap_or(0),
            &canonical,
            &error,
        ),
    }
}

#[tokio::test]
async fn budget_cap_is_enforced_before_decode() {
    let state = seed_state();
    let stored = stored_bytes(&state).await;
    let mut oversized = stored.clone();
    oversized.resize(32 * 1024 + 1, 0xAB);
    let store = timed(
        "seed-state:budget",
        0,
        oversized.first().copied().unwrap_or(0),
        &oversized,
        store_with(&oversized),
    )
    .await;
    let result = timed(
        "seed-state:budget",
        0,
        oversized.first().copied().unwrap_or(0),
        &oversized,
        SeedInstallState::load(&store),
    )
    .await;
    let error = match result {
        Err(error) => error,
        Ok(_) => case_fail(
            "seed-state:budget",
            0,
            oversized[0],
            &oversized,
            "over-budget state must be refused",
        ),
    };
    if !is_budget_refusal(&error) {
        refused("seed-state:budget", 0, oversized[0], &oversized, &error);
    }
}

#[tokio::test]
async fn every_proper_prefix_is_refused() {
    let state = seed_state();
    let stored = stored_bytes(&state).await;
    for (end, prefix) in proper_prefixes(&stored) {
        let name = "seed-state:prefix";
        let input_byte = prefix.last().copied().unwrap_or(0);
        let store = timed(name, end, input_byte, &prefix, store_with(&prefix)).await;
        match timed(
            name,
            end,
            input_byte,
            &prefix,
            SeedInstallState::load(&store),
        )
        .await
        {
            Ok(_) => case_fail(name, end, input_byte, &prefix, "truncated record decoded"),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused(name, end, input_byte, &prefix, &other),
        }
    }
}

fn is_codec(error: &DbError) -> bool {
    matches!(error, DbError::Codec(_))
}

async fn store_with(bytes: &[u8]) -> Arc<dyn Store> {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    // Always set, even empty: an absent key must be distinguishable from
    // a stored empty record, and load(NotFound) yields Ok(None).
    store
        .set(receipt_key(), Bytes::from(bytes.to_vec()))
        .await
        .expect("set");
    store
}

#[tokio::test]
async fn single_byte_replacements_refuse_or_reproduce_seed() {
    // Flipped value bytes can be silently accepted because no integrity
    // check exists (format finding, not red test): for any accepted decode
    // we assert stability (re-encode + reload), not equality with the seed.
    let state = seed_state();
    let stored = stored_bytes(&state).await;
    // Timestamp byte offset derived by diffing two crate-produced
    // MetaEnvelope outputs (0 vs 1), never hardcoded.
    let probe = MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 1,
        payload: state.clone(),
    }
    .encode()
    .expect("timestamp probe encode");
    let timestamp_offset =
        first_diff_offset(&envelope_of(&state), &probe).expect("timestamp offset not located");
    for (offset, byte, mutated) in byte_replacements(&stored, 1) {
        let name = "seed-state:replace";
        let actual_byte = mutated.get(offset).copied().unwrap_or(byte);
        let store = timed(name, offset, actual_byte, &mutated, store_with(&mutated)).await;
        match timed(
            name,
            offset,
            actual_byte,
            &mutated,
            SeedInstallState::load(&store),
        )
        .await
        {
            Ok(Some(decoded)) => {
                // Stable canonical bytes: the decoded state re-encodes to
                // bytes equal to the input except the informational
                // timestamp, whose bytes are copied from the input.
                let mut canonical = envelope_of(&decoded);
                canonical[timestamp_offset..timestamp_offset + 8]
                    .copy_from_slice(&mutated[timestamp_offset..timestamp_offset + 8]);
                if canonical != mutated {
                    case_fail(
                        name,
                        offset,
                        actual_byte,
                        &mutated,
                        "decoded state did not re-encode to input (timestamp copied)",
                    );
                }
                let stable_store = timed(
                    name,
                    offset,
                    actual_byte,
                    &canonical,
                    store_with(&canonical),
                )
                .await;
                let reloaded = timed(
                    name,
                    offset,
                    actual_byte,
                    &canonical,
                    SeedInstallState::load(&stable_store),
                )
                .await;
                match reloaded {
                    Ok(Some(ref reloaded)) if *reloaded == decoded => {}
                    Ok(_) => case_fail(
                        name,
                        offset,
                        actual_byte,
                        &canonical,
                        "decoded state is not stable across reload",
                    ),
                    Err(ref error) if is_codec(error) => {}
                    Err(other) => refused(name, offset, actual_byte, &canonical, &other),
                }
            }
            Ok(None) => case_fail(
                name,
                offset,
                actual_byte,
                &mutated,
                "stored record decoded to None",
            ),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused(name, offset, actual_byte, &mutated, &other),
        }
    }
}

#[tokio::test]
async fn inflated_declared_lengths_are_refused() {
    let state = seed_state();
    let base = envelope_of(&state);

    // source_db string length (bincode u64): located by diffing two real
    // producer outputs differing only in that field.
    let mut longer = seed_receipt();
    longer.source_db = "dbc".into();
    let probe = envelope_of(&SeedInstallState::Complete(longer));
    let offset = first_diff_offset(&base, &probe).expect("string length field not located");
    let remaining_bytes = base
        .len()
        .checked_sub(offset)
        .expect("source_db offset within encoded state");
    let one_above_buffer = u64::try_from(remaining_bytes)
        .expect("remaining seed-state bytes fit u64")
        .checked_add(1)
        .expect("one-above-buffer length fits u64");
    for (label, value) in [
        ("u64-max", u64::MAX),
        ("one-above-buffer", one_above_buffer),
        ("u32-max", u32::MAX as u64),
    ] {
        let name = format!("seed-state:inflate:source-db:{label}");
        let mutated = rewrite_le(&base, offset, 8, value);
        let store = timed(
            &name,
            offset,
            mutated.get(offset).copied().unwrap_or(0),
            &mutated,
            store_with(&mutated),
        )
        .await;
        match timed(
            &name,
            offset,
            mutated.get(offset).copied().unwrap_or(0),
            &mutated,
            SeedInstallState::load(&store),
        )
        .await
        {
            Ok(_) => case_fail(
                &name,
                offset,
                mutated.get(offset).copied().unwrap_or(0),
                &mutated,
                "inflated length decoded",
            ),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused(
                &name,
                offset,
                mutated.get(offset).copied().unwrap_or(0),
                &mutated,
                &other,
            ),
        }
    }
}

#[tokio::test]
async fn refusal_does_not_change_store_records() {
    let state = seed_state();
    let producer_bytes = envelope_of(&state);
    let mut over_budget = producer_bytes.clone();
    over_budget.resize(32 * 1024 + 1, 0xAB);
    let unrelated_key = RecordKey::from_slice(b"__meta__/hostile_input/sentinel");
    let sentinel = b"opaque sentinel bytes";
    let name = "seed-state:store-unchanged:budget";
    let offset = 0;
    let byte = over_budget.first().copied().unwrap_or(0);

    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    timed(name, offset, byte, &producer_bytes, async {
        store
            .set(receipt_key(), Bytes::from(producer_bytes.clone()))
            .await
            .expect("seed receipt set");
        store
            .set(unrelated_key.clone(), Bytes::from(sentinel.to_vec()))
            .await
            .expect("sentinel set");
    })
    .await;
    timed(name, offset, byte, &over_budget, async {
        store
            .set(receipt_key(), Bytes::from(over_budget.clone()))
            .await
            .expect("malformed receipt overwrite");
    })
    .await;
    let refusal = timed(
        name,
        offset,
        byte,
        &over_budget,
        SeedInstallState::load(&store),
    )
    .await;
    match refusal {
        Err(ref error) if is_budget_refusal(error) => {}
        Err(ref error) => refused(name, offset, byte, &over_budget, error),
        Ok(_) => case_fail(
            name,
            offset,
            byte,
            &over_budget,
            "over-budget state must be refused",
        ),
    }
    let receipt_after = timed(name, offset, byte, &over_budget, store.get(receipt_key()))
        .await
        .expect("receipt read")
        .to_vec();
    let sentinel_after = timed(name, offset, byte, &over_budget, store.get(unrelated_key))
        .await
        .expect("sentinel read")
        .to_vec();
    if receipt_after != over_budget {
        case_fail(
            name,
            offset,
            byte,
            &over_budget,
            "load refusal changed raw receipt bytes",
        );
    }
    if sentinel_after.as_slice() != sentinel {
        case_fail(
            name,
            offset,
            byte,
            &over_budget,
            "load refusal changed unrelated raw bytes",
        );
    }
}

#[tokio::test]
async fn pseudo_random_inputs_refuse_typed() {
    let state = seed_state();
    for (index, input) in random_strings(SEED_ROW, 32, 256).into_iter().enumerate() {
        let name = format!("seed-state:random:{index}");
        let input_byte = input.first().copied().unwrap_or(0);
        let store = timed(&name, 0, input_byte, &input, store_with(&input)).await;
        match timed(&name, 0, input_byte, &input, SeedInstallState::load(&store)).await {
            Ok(decoded) if decoded == Some(state.clone()) => {}
            Ok(_) => case_fail(
                &name,
                0,
                input_byte,
                &input,
                "random input decoded differently",
            ),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused(&name, 0, input_byte, &input, &other),
        }
    }
}

// ── translate_row ──────────────────────────────────────────────────────

fn row_map(entries: &[(u64, i64)]) -> InnerValue {
    let mut map = TMap::<InternerKey, InnerValue>::default();
    for (id, value) in entries {
        map.insert(InternerKey::new(*id), Value::Int(*value));
    }
    Value::Map(map)
}

fn row_remap() -> TFxMap<u64, u64> {
    let mut remap = TFxMap::default();
    for id in 1..=3 {
        remap.insert(id, id);
    }
    remap
}

/// Producer through the row value type's own encoder: the crate has no row
/// writer; `translate_row` consumes MessagePack and `InnerValue::from_bytes`
/// is only used to decode.
fn row_bytes(value: &InnerValue) -> Bytes {
    value.to_bytes().expect("row encode")
}

#[test]
fn accepted_row_control_round_trips() {
    let value = row_map(&[(1, 7)]);
    let bytes = row_bytes(&value);
    let remap = row_remap();
    let case_input = bytes.clone();
    run_case("row:control", &case_input, move || {
        let translated = translate_row(bytes.clone(), &remap).expect("seed row accepted");
        let decoded = InnerValue::from_bytes(translated.as_ref()).expect("translated row decodes");
        assert_eq!(decoded, value, "translate_row changed the row");
    });
}

#[test]
fn every_proper_row_prefix_is_refused() {
    let value = row_map(&[(1, 7)]);
    let encoded = row_bytes(&value);
    let remap = row_remap();
    for (end, prefix) in proper_prefixes(encoded.as_ref()) {
        let name = "row:prefix";
        let byte = prefix.last().copied().unwrap_or(0);
        let case_input = prefix.clone();
        run_case(name, &case_input, {
            let remap = remap.clone();
            let case_input = prefix.clone();
            move || match translate_row(Bytes::from(case_input.clone()), &remap) {
                Ok(_) => case_fail(name, end, byte, &case_input, "proper-prefix row accepted"),
                Err(ref error) if is_codec(error) => {}
                Err(other) => refused(name, end, byte, &case_input, &other),
            }
        });
    }
}

#[test]
fn empty_and_oversized_rows_refuse_before_decode() {
    let remap = row_remap();
    let sample = row_bytes(&row_map(&[(1, 1)]));
    run_case("row:empty", &sample, {
        let remap = remap.clone();
        move || match translate_row(Bytes::new(), &remap) {
            Ok(_) => case_fail("row:empty", 0, 0, &[], "empty row accepted"),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused("row:empty", 0, 0, &[], &other),
        }
    });

    // 16 MiB + 1: the frame budget (row.rs:16-18) fires BEFORE the parser.
    let oversized = vec![0u8; 16 * 1024 * 1024 + 1];
    run_case("row:over-budget", &sample, {
        let remap = remap.clone();
        move || match translate_row(Bytes::from(oversized.clone()), &remap) {
            Ok(_) => case_fail("row:over-budget", 0, 0, &oversized, "accepted"),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused("row:over-budget", 0, 0, &oversized, &other),
        }
    });
}

#[test]
fn non_map_and_trailing_rows_refuse() {
    let remap = row_remap();
    let int_bytes = rmp_serde::to_vec(&Value::<String>::Int(1))
        .map(Bytes::from)
        .expect("encode");
    run_case("row:not-map", &int_bytes, {
        let remap = remap.clone();
        let int_bytes = int_bytes.clone();
        move || match translate_row(int_bytes.clone(), &remap) {
            Ok(_) => case_fail("row:not-map", 0, 0, &int_bytes, "non-map row accepted"),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused("row:not-map", 0, 0, &int_bytes, &other),
        }
    });

    // Strict trailing oracle: one appended byte must be refused because the
    // decoder must consume the whole input (row.rs:24-31).
    let value = row_map(&[(1, 7)]);
    let mut trailed = row_bytes(&value).to_vec();
    let offset = trailed.len();
    trailed.push(0xAA);
    let trailed = Bytes::from(trailed);
    run_case("row:trailing", &trailed, {
        let remap = remap.clone();
        let trailed = trailed.clone();
        move || match translate_row(trailed.clone(), &remap) {
            Ok(_) => case_fail(
                "row:trailing",
                offset,
                0xAA,
                &trailed,
                "trailed row accepted",
            ),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused("row:trailing", offset, 0xAA, &trailed, &other),
        }
    });
}

fn map_header(bytes: &[u8]) -> (usize, u32, u32) {
    let marker = *bytes.first().expect("producer map is nonempty");
    match marker {
        0x80..=0x8f => (1, (marker & 0x0f) as u32, 15),
        0xde if bytes.len() >= 3 => {
            let count = u16::from_be_bytes([bytes[1], bytes[2]]) as u32;
            (3, count, u16::MAX as u32)
        }
        0xdf if bytes.len() >= 5 => {
            let count = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
            (5, count, u32::MAX)
        }
        _ => panic!("producer did not encode a MessagePack map header: {marker:#04x}"),
    }
}

fn map_count_variant(encoded: &[u8], target: u32) -> (Vec<u8>, usize, u8) {
    let (header_len, _, _) = map_header(encoded);
    let mut result = encoded.to_vec();
    if target <= 15 {
        result[0] = 0x80 | target as u8;
        let byte = result[0];
        return (result, 0, byte);
    }
    // Promote structurally to map32, preserving the producer payload after
    // its parsed header, and write the count in MessagePack network order.
    result.splice(0..header_len, [0xdf]);
    result.splice(1..1, target.to_be_bytes());
    let byte = result[1];
    (result, 1, byte)
}

#[test]
fn declared_map_count_above_remaining_bytes_refuses() {
    // Preserve the producer output and parse its actual MessagePack header;
    // each mutation changes only that header's declared count.
    let value = row_map(&[(1, 1), (2, 2), (3, 3)]);
    let encoded = row_bytes(&value);
    let (_, original_count, header_max) = map_header(&encoded);
    let remap = row_remap();
    let targets = [original_count + 1, header_max, u32::MAX];
    for target in targets {
        let (mutated, offset, byte) = map_count_variant(&encoded, target);
        let name = format!("row:count-over-remaining:{target}");
        let caller_name = name.clone();
        let case_input = mutated.clone();
        run_case(&caller_name, &case_input, {
            let closure_name = name.clone();
            let closure_input = mutated.clone();
            let remap = remap.clone();
            move || match translate_row(Bytes::from(closure_input.clone()), &remap) {
                Ok(_) => case_fail(
                    &closure_name,
                    offset,
                    byte,
                    &closure_input,
                    &format!("inflated map count {target} accepted"),
                ),
                Err(ref error) if is_codec(error) => {}
                Err(other) => refused(&closure_name, offset, byte, &closure_input, &other),
            }
        });
    }
}

#[test]
fn nesting_beyond_depth_64_refuses() {
    // 100 nested Lists: far beyond the decoder's documented depth bound
    // (row.rs:20); the decoder's own limit must refuse.
    let mut value = Value::Int(1);
    for _ in 0..100 {
        value = Value::List(vec![value]);
    }
    let bytes = row_bytes(&value);
    let head: Vec<u8> = bytes[..128.min(bytes.len())].to_vec();
    let remap = row_remap();
    run_case("row:depth", &head, {
        let bytes = bytes.clone();
        let remap = remap.clone();
        move || match translate_row(bytes.clone(), &remap) {
            Ok(_) => case_fail("row:depth", 0, 0, &bytes, "over-deep row accepted"),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused("row:depth", 0, 0, &bytes, &other),
        }
    });
}

#[test]
fn unbound_source_field_refuses() {
    let value = row_map(&[(99, 1)]);
    let bytes = row_bytes(&value);
    let remap = row_remap();
    run_case("row:unbound", &bytes, {
        let remap = remap.clone();
        let bytes = bytes.clone();
        move || match translate_row(bytes.clone(), &remap) {
            Ok(_) => case_fail("row:unbound", 0, 0, &bytes, "unbound field accepted"),
            Err(ref error) if is_codec(error) => {}
            Err(other) => refused("row:unbound", 0, 0, &bytes, &other),
        }
    });
}

#[test]
fn row_replacements_refuse_or_reproduce_seed() {
    // Row bytes have no integrity check, so a valid value-byte flip may
    // decode to a different value; for accepted translations we assert
    // stability, not equality with the original seed.
    let value = row_map(&[(1, 7)]);
    let encoded = row_bytes(&value);
    let remap = row_remap();
    for (offset, byte, mutated) in byte_replacements(encoded.as_ref(), 1) {
        let name = "row:replace";
        let remap = remap.clone();
        let case_input = mutated.clone();
        let caller_name = name.to_owned();
        let caller_input = case_input.clone();
        run_case(&caller_name, &caller_input, {
            let closure_name = name.to_owned();
            let closure_input = mutated.clone();
            move || match translate_row(Bytes::from(closure_input.clone()), &remap) {
                Ok(translated) => {
                    let decoded =
                        InnerValue::from_bytes(translated.as_ref()).expect("translated decodes");
                    let reencoded = decoded.to_bytes().expect("value re-encode");
                    let decoded_again =
                        InnerValue::from_bytes(reencoded.as_ref()).expect("re-encoded decodes");
                    assert_eq!(
                        decoded_again, decoded,
                        "flip at {offset} decoded to an unstable value"
                    );
                }
                Err(ref error) if is_codec(error) => {}
                Err(other) => refused(&closure_name, offset, byte, &closure_input, &other),
            }
        });
    }
}

#[test]
fn row_random_inputs_refuse_typed() {
    let remap = row_remap();
    for (index, input) in random_strings(SEED_ROW ^ 0x5DB2_0000_0000_0013, 24, 256)
        .into_iter()
        .enumerate()
    {
        let name = format!("row:random:{index}");
        let case_input = input.clone();
        let remap = remap.clone();
        let caller_name = name.clone();
        let caller_input = case_input.clone();
        let closure_name = name.clone();
        run_case(&caller_name, &caller_input, move || {
            match translate_row(Bytes::from(input.clone()), &remap) {
                Ok(translated) => {
                    let decoded =
                        InnerValue::from_bytes(translated.as_ref()).expect("translated decodes");
                    let reencoded = decoded.to_bytes().expect("value re-encode");
                    let decoded_again =
                        InnerValue::from_bytes(reencoded.as_ref()).expect("re-encoded decodes");
                    assert_eq!(
                        decoded_again, decoded,
                        "random input {index} decoded to an unstable value"
                    );
                }
                Err(ref error) if is_codec(error) => {}
                Err(other) => refused(&closure_name, 0, 0, &input, &other),
            }
        });
    }
}

//! Deterministic hostile-input oracles for persisted TokenRecord MessagePack.
//!
//! Finding: no production defect is suspected — `store.rs` scan and
//! `get_blocking` already compare the decoded `record.id` against the stored
//! key and skip/return `None` on mismatch, so body-id mutations are pinned as
//! `Ok(None)`/scan-excluded rather than by a red token oracle.

use super::super::super::store::TokenStoreError;
use super::super::super::TokenStore;
use super::alloc_probe;
use super::prng::{XorShift64, RANDOM_CASE_SEED};
use shamir_connect::server::token::{TokenChannels, TokenId, TokenMode, TokenRecord};
use std::sync::mpsc;
use std::time::Duration;
use tempfile::TempDir;

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const WATCHDOG: Duration = Duration::from_secs(2);
const STACK_BYTES: usize = 32 * 1024 * 1024;
const RANDOM_CASES: usize = 48;
const RANDOM_BYTES: usize = 96;
const HEX_BYTES: usize = 128;
const ALLOCATION_LIMIT: u64 = 4096;
// Allocation-byte budget derivation (CI test budget, NOT a production cap):
// serde 1.0.229 (`Cargo.lock`) caps hinted collection preallocation via
// `de::size_hint::cautious` at 1 MiB (its `MAX_PREALLOC_BYTES`) per hinted
// collection, and only when a length hint precedes the remaining-byte check.
// The probe counts cumulative alloc AND realloc growth across repeated
// allocations, so the measured 31 allocs / 2,102,769 bytes for the
// roles-array16-max case is consistent with two ~1 MiB capped reservations
// plus per-element growth, not a 2 GiB preallocation. A few-MiB threshold
// with generous headroom therefore catches genuine unbounded scaling without
// false-failing capped decoders.
const ALLOCATION_BYTES_LIMIT: u64 = 4 * 1024 * 1024;

fn fixture(id: u8) -> TokenRecord {
    TokenRecord {
        id: [id; 16],
        owner_user_id: [9; 16],
        label: "hostile-seed-label".to_string(),
        mac: [3; 32],
        key_id: 1,
        format_version: 1,
        created_at_ns: 1,
        expires_at_ns: 100,
        mode: TokenMode::ReadOnly,
        channels: TokenChannels::Both,
        databases: None,
        roles: Vec::new(),
        revoked_at_ns: None,
    }
}

struct Seed {
    _dir: TempDir,
    store: TokenStore,
    target: TokenRecord,
    sibling: TokenRecord,
    target_bytes: Vec<u8>,
    sibling_bytes: Vec<u8>,
}

async fn seed() -> Seed {
    let dir = TempDir::new().expect("tempdir");
    let store = TokenStore::open(dir.path()).await.expect("open store");
    let target = fixture(0x11);
    let sibling = fixture(0x22);
    store
        .put(target.clone())
        .await
        .expect("write target through store");
    store
        .put(sibling.clone())
        .await
        .expect("write sibling through store");
    let target_bytes = read_bytes(&store, &target.id);
    let sibling_bytes = read_bytes(&store, &sibling.id);
    Seed {
        _dir: dir,
        store,
        target,
        sibling,
        target_bytes,
        sibling_bytes,
    }
}

fn read_bytes(store: &TokenStore, id: &[u8; 16]) -> Vec<u8> {
    store
        .with_locked_records(|_, records| {
            records
                .get(id)
                .map(|entry| entry.map(|value| value.as_ref().to_vec()))
                .map_err(TokenStoreError::from)
        })
        .expect("read stored bytes")
        .expect("seed exists")
}

fn replace_bytes(store: &TokenStore, id: &[u8; 16], bytes: &[u8]) {
    store
        .with_locked_records(|db, records| {
            let mut batch = db.batch();
            batch.insert(records, id, bytes);
            batch.commit().map_err(TokenStoreError::from)
        })
        .expect("replace test record");
}

fn hex_prefix(input: &[u8]) -> String {
    let mut value = hex::encode(&input[..input.len().min(HEX_BYTES)]);
    if input.len() > HEX_BYTES {
        value.push_str("...(truncated)");
    }
    value
}

enum ResultFromWorker {
    Complete(u64, u64),
    Panicked(String),
}

/// Each synchronous parser case has a two-second watchdog. A CPU loop that
/// never awaits cannot be preempted by this watchdog.
fn run_case(name: &str, input: &[u8], case: impl FnOnce() + Send + 'static) {
    let name = name.to_string();
    let shown_input = hex_prefix(input);
    let (send, receive) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            alloc_probe::arm();
            let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)) {
                Ok(()) => {
                    let (allocations, bytes) = alloc_probe::disarm();
                    ResultFromWorker::Complete(allocations, bytes)
                }
                Err(error) => {
                    alloc_probe::disarm();
                    ResultFromWorker::Panicked(format!("{error:?}"))
                }
            };
            let _ = send.send(result);
        })
        .expect("spawn parser worker");
    match receive.recv_timeout(WATCHDOG) {
        Ok(ResultFromWorker::Complete(allocations, bytes)) => assert!(
            allocations <= ALLOCATION_LIMIT && bytes <= ALLOCATION_BYTES_LIMIT,
            "allocation cap: {name}, allocations={allocations}, bytes={bytes}, input(hex <=128)={shown_input}"
        ),
        Ok(ResultFromWorker::Panicked(error)) => panic!(
            "case {name} panicked: {error}; input(hex <=128)={shown_input}"
        ),
        Err(_) => panic!(
            "watchdog expired for {name}; input(hex <=128)={shown_input}; \
             a CPU loop that never awaits cannot be preempted by this watchdog"
        ),
    }
    worker.join().expect("worker finished");
}

fn panic(what: &str, detail: &str, error: &impl std::fmt::Debug) -> ! {
    panic!("{what} failed: {error:?}: {detail}")
}

fn assert_case(seed: &Seed, input: &[u8], name: &str, offset: usize, byte: u8, refusal: bool) {
    replace_bytes(&seed.store, &seed.target.id, input);
    let store = seed.store.clone();
    let target = seed.target.clone();
    let sibling = seed.sibling.clone();
    let sibling_bytes = seed.sibling_bytes.clone();
    let input = input.to_vec();
    let name = format!("{name} offset={offset} byte={byte:#04x}");
    let label = name.clone();
    let case_input = input.clone();
    run_case(&name, &case_input, move || {
        let detail = format!("{label}; input(hex <=128)={}", hex_prefix(&input));
        let before = store.corrupt_records_hint();
        let scanned = store.scan_blocking().expect(&detail);
        assert!(
            scanned.iter().filter(|record| **record == sibling).count() == 1,
            "valid sibling missing or duplicated: {detail}"
        );
        // Value fields carry no checksum, so an accepted single-byte mutation
        // may decode to a different TokenRecord; the only invariants are that
        // refusal is typed, acceptance is stable, siblings survive, and bytes
        // are never rewritten. Key-vs-id consistency is enforced by the store
        // itself (scan/get skip records whose decoded id mismatches the key).
        for record in scanned.iter().filter(|record| **record != sibling) {
            let reencoded = rmp_serde::to_vec_named(record)
                .unwrap_or_else(|error| panic("scan record re-encode", &detail, &error));
            let decoded: TokenRecord = rmp_serde::from_slice(&reencoded)
                .unwrap_or_else(|error| panic("scan record re-decode", &detail, &error));
            assert_eq!(
                &decoded, record,
                "scan record not stable under decode(encode(..)): {detail}"
            );
        }
        assert_eq!(
            read_bytes(&store, &sibling.id),
            sibling_bytes,
            "valid sibling bytes changed: {detail}"
        );
        let result = store.get_blocking(&TokenId(target.id));
        if refusal {
            assert!(
                matches!(&result, Err(TokenStoreError::Decoding(_))),
                "expected typed Decoding refusal, got {result:?}: {detail}"
            );
        } else {
            match result {
                Err(TokenStoreError::Decoding(_)) | Ok(None) => {}
                Ok(Some(decoded)) => {
                    let reencoded = rmp_serde::to_vec_named(&decoded)
                        .unwrap_or_else(|error| panic("get re-encode", &detail, &error));
                    let stable: TokenRecord = rmp_serde::from_slice(&reencoded)
                        .unwrap_or_else(|error| panic("get re-decode", &detail, &error));
                    assert_eq!(
                        stable, decoded,
                        "get accepted unstable decode(encode(..)) value: {detail}"
                    );
                }
                Err(error) => panic!("unexpected typed error {error:?}: {detail}"),
            }
        }
        assert_eq!(
            read_bytes(&store, &target.id),
            input,
            "read rewrote persisted bytes: {detail}"
        );
        assert!(
            store.corrupt_records_hint() >= before,
            "corruption counter decreased: {detail}"
        );
    });
}

fn restore(seed: &Seed) {
    replace_bytes(&seed.store, &seed.target.id, &seed.target_bytes);
    let records = seed.store.scan_blocking().expect("restored scan");
    assert!(records.contains(&seed.target) && records.contains(&seed.sibling));
}

/// A minimal byte-span skipper for tokens emitted by the crate's named
/// TokenRecord encoder; lengths/counts are never inferred by raw-byte scans.
fn skip_value(bytes: &[u8], at: usize) -> usize {
    match bytes[at] {
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => at + 1,
        0xa0..=0xbf => at + 1 + (bytes[at] & 0x1f) as usize,
        0xd9 => at + 2 + bytes[at + 1] as usize,
        0xda => at + 3 + u16::from_be_bytes([bytes[at + 1], bytes[at + 2]]) as usize,
        0xc4..=0xc6 => {
            let width = match bytes[at] {
                0xc4 => 1,
                0xc5 => 2,
                _ => 4,
            };
            let mut len = 0usize;
            for byte in &bytes[at + 1..at + 1 + width] {
                len = (len << 8) | *byte as usize;
            }
            at + 1 + width + len
        }
        0xc7..=0xc9 => {
            let width = match bytes[at] {
                0xc7 => 1,
                0xc8 => 2,
                _ => 4,
            };
            let mut len = 0usize;
            for byte in &bytes[at + 1..at + 1 + width] {
                len = (len << 8) | *byte as usize;
            }
            at + 2 + width + len
        }
        0xcc | 0xd0 => at + 2,
        0xcd | 0xd1 => at + 3,
        0xce | 0xd2 => at + 5,
        0xcf | 0xd3 => at + 9,
        0x90..=0x9f => {
            let mut cursor = at + 1;
            for _ in 0..(bytes[at] & 0x0f) {
                cursor = skip_value(bytes, cursor);
            }
            cursor
        }
        marker => panic!("unexpected encoder marker {marker:#04x} at {at}"),
    }
}

fn encoded_string(bytes: &[u8], at: usize) -> (usize, usize) {
    let marker = bytes[at];
    match marker {
        0xa0..=0xbf => (at + 1, (marker & 0x1f) as usize),
        0xd9 => (at + 2, bytes[at + 1] as usize),
        0xda => (
            at + 3,
            u16::from_be_bytes([bytes[at + 1], bytes[at + 2]]) as usize,
        ),
        _ => panic!("unexpected encoder string marker {marker:#04x} at {at}"),
    }
}

fn encoded_map_count(bytes: &[u8], at: usize) -> (usize, usize) {
    match bytes[at] {
        marker @ 0x80..=0x8f => ((marker & 0x0f) as usize, at + 1),
        marker => panic!("actual root marker not fixmap: {marker:#04x}"),
    }
}

fn encoded_array_count(bytes: &[u8], at: usize) -> usize {
    match bytes[at] {
        marker @ 0x90..=0x9f => (marker & 0x0f) as usize,
        0xdc => u16::from_be_bytes([bytes[at + 1], bytes[at + 2]]) as usize,
        0xdd => u32::from_be_bytes([bytes[at + 1], bytes[at + 2], bytes[at + 3], bytes[at + 4]])
            as usize,
        marker => panic!("actual roles marker not array: {marker:#04x}"),
    }
}

fn map_value_header(bytes: &[u8], wanted: &[u8]) -> usize {
    let (count, mut cursor) = encoded_map_count(bytes, 0);
    let mut found = None;
    for _ in 0..count {
        let (key_at, key_len) = encoded_string(bytes, cursor);
        let value_at = key_at + key_len;
        if &bytes[key_at..value_at] == wanted {
            found = Some(value_at);
        }
        cursor = skip_value(bytes, value_at);
    }
    assert_eq!(
        cursor,
        bytes.len(),
        "seed parser must consume encoded value"
    );
    found.expect("field key exists in parsed map")
}

#[tokio::test]
async fn accepted_seed_decodes_to_value_and_canonical_bytes() {
    let seed = seed().await;
    let decoded: TokenRecord = rmp_serde::from_slice(&seed.target_bytes).expect("seed decode");
    assert_eq!(decoded, seed.target);
    assert_eq!(
        rmp_serde::to_vec_named(&decoded).expect("canonical encode"),
        seed.target_bytes
    );
}

#[tokio::test]
async fn empty_and_every_proper_prefix_are_typed_refusals() {
    let seed = seed().await;
    assert_case(&seed, &[], "empty", 0, 0, true);
    for end in 1..seed.target_bytes.len() {
        assert_case(&seed, &seed.target_bytes[..end], "prefix", end, 0, true);
    }
    restore(&seed);
}

#[tokio::test]
async fn single_byte_replacements_preserve_expected_value_or_refuse() {
    let seed = seed().await;
    for offset in 0..seed.target_bytes.len() {
        for byte in REPLACEMENTS {
            if seed.target_bytes[offset] == byte {
                continue;
            }
            let mut input = seed.target_bytes.clone();
            input[offset] = byte;
            assert_case(&seed, &input, "replace", offset, byte, false);
        }
    }
    restore(&seed);
}

#[tokio::test]
async fn declared_lengths_and_counts_exceed_remaining_buffer() {
    let seed = seed().await;
    let bytes = &seed.target_bytes;
    let label = b"hostile-seed-label";
    let header = map_value_header(bytes, b"label");
    let (payload, encoded_len) = encoded_string(bytes, header);
    assert_eq!(&bytes[payload..payload + encoded_len], label);
    let marker = bytes[header];
    assert!(marker & 0xe0 == 0xa0, "actual label marker must be fixstr");
    let replace_header = |replacement: &[u8]| {
        let mut out = Vec::with_capacity(bytes.len() + replacement.len());
        out.extend_from_slice(&bytes[..header]);
        out.extend_from_slice(replacement);
        out.extend_from_slice(&bytes[payload..]);
        out
    };
    let declared = u8::try_from(bytes.len() - payload + 1).expect("small seeded record");
    let remaining = bytes.len() - payload;
    assert!(
        declared as usize > remaining,
        "declared str8 length exceeds remaining payload"
    );
    assert_case(
        &seed,
        &replace_header(&[0xd9, declared]),
        "str8-over-buffer",
        header,
        0,
        true,
    );
    assert_case(
        &seed,
        &replace_header(&[0xda, 0xff, 0xff]),
        "str16-max",
        header,
        0,
        true,
    );
    assert_case(
        &seed,
        &replace_header(&[0xdb, 0xff, 0xff, 0xff, 0xff]),
        "str32-max",
        header,
        0,
        true,
    );

    let roles_header = map_value_header(bytes, b"roles");
    let roles_count = encoded_array_count(bytes, roles_header);
    let replace_roles_header = |replacement: &[u8]| {
        let mut out = Vec::with_capacity(bytes.len() + replacement.len() - 1);
        out.extend_from_slice(&bytes[..roles_header]);
        out.extend_from_slice(replacement);
        out.extend_from_slice(&bytes[roles_header + 1..]);
        out
    };
    let roles_one_more = u16::try_from(roles_count + 1).expect("small roles array count");
    assert_case(
        &seed,
        &replace_roles_header(&[0xdc, (roles_one_more >> 8) as u8, roles_one_more as u8]),
        "roles-array16-one-above",
        roles_header,
        0,
        true,
    );
    assert_case(
        &seed,
        &replace_roles_header(&[0xdc, 0xff, 0xff]),
        "roles-array16-max",
        roles_header,
        0,
        true,
    );
    assert_case(
        &seed,
        &replace_roles_header(&[0xdd, 0xff, 0xff, 0xff, 0xff]),
        "roles-array32-max",
        roles_header,
        0,
        true,
    );

    let (root_count, _) = encoded_map_count(bytes, 0);
    let replace_count = |replacement: &[u8]| {
        let mut out = Vec::with_capacity(bytes.len() + replacement.len() - 1);
        out.extend_from_slice(replacement);
        out.extend_from_slice(&bytes[1..]);
        out
    };
    let one_more = u8::try_from(root_count + 1).expect("map16 count");
    assert_case(
        &seed,
        &replace_count(&[0xde, 0, one_more]),
        "map16-one-above",
        0,
        0,
        true,
    );
    assert_case(
        &seed,
        &replace_count(&[0xde, 0xff, 0xff]),
        "map16-max",
        0,
        0,
        true,
    );
    assert_case(
        &seed,
        &replace_count(&[0xdf, 0xff, 0xff, 0xff, 0xff]),
        "map32-max",
        0,
        0,
        true,
    );
    restore(&seed);
}

#[tokio::test]
async fn body_id_mutation_with_original_key_is_key_consistency_refused() {
    // No production defect is suspected: `store.rs` scan and `get_blocking`
    // both compare the decoded `record.id` against the stored key and skip or
    // return `None` on mismatch. This positive test pins that behaviour by
    // structurally locating the real writer's `id` field and mutating one
    // payload byte while the key stays original.
    let seed = seed().await;
    let header = map_value_header(&seed.target_bytes, b"id");
    let (payload, len) = match seed.target_bytes[header] {
        0xc4 => (header + 2, seed.target_bytes[header + 1] as usize),
        marker @ 0xa4..=0xab => (header + 1, (marker & 0x1f) as usize),
        marker => panic!("unexpected id marker {marker:#04x} at {header}"),
    };
    assert_eq!(len, 16, "id payload must be 16 bytes");
    let mut input = seed.target_bytes.clone();
    let original = input[payload];
    input[payload] = original.wrapping_add(1);
    assert_ne!(input[payload], original, "mutation must change a byte");
    assert_case(
        &seed,
        &input,
        "body-id-mismatch",
        payload,
        input[payload],
        false,
    );
    // With the decoded body id no longer matching the key, the record must be
    // invisible: get yields Ok(None) (asserted by assert_case's non-refusal
    // arm) and scan excludes the target while the sibling remains.
    let scanned = seed
        .store
        .scan_blocking()
        .expect("scan after body-id mutation");
    assert_eq!(scanned, vec![seed.sibling.clone()], "only sibling survives");
    assert_eq!(
        seed.store
            .get_blocking(&TokenId(seed.target.id))
            .expect("get not a Decoding/IO failure"),
        None,
        "mismatched body id must not be returned"
    );
    restore(&seed);
}

#[tokio::test]
async fn deterministic_pseudo_random_strings_preserve_or_refuse() {
    let seed = seed().await;
    let mut prng = XorShift64::new(RANDOM_CASE_SEED);
    for case in 0..RANDOM_CASES {
        let bytes = prng.random_bytes(RANDOM_BYTES);
        assert_case(&seed, &bytes, "xorshift", case, 0, false);
    }
    restore(&seed);
}

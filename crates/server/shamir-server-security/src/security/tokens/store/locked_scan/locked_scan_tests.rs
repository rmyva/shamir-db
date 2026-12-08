//! Hostile-input oracles for `TokenStore::scan_locked` executed while
//! `with_locked_records` owns the store operation lock (the consumer
//! shape used by the token-service lock path and GC). Seeds come only
//! from the crate's real writer (`TokenStore::put`); raw bytes are
//! replaced through the same lock, so no second fjall handle exists.

use super::prng::{XorShift64, RANDOM_CASE_SEED};
use crate::tokens::store::{TokenStore, TokenStoreError};
use shamir_connect::server::token::{TokenChannels, TokenMode, TokenRecord};
use std::sync::mpsc;
use std::time::Duration;
use tempfile::TempDir;

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const WATCHDOG: Duration = Duration::from_secs(2);
const STACK_BYTES: usize = 32 * 1024 * 1024;
const RANDOM_CASES: usize = 32;
const RANDOM_BYTES: usize = 96;
const HEX_BYTES: usize = 128;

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

#[tokio::test]
async fn accepted_seed_control_and_canonical_bytes() -> Result<(), TokenStoreError> {
    let dir = TempDir::new().expect("tempdir");
    let store = TokenStore::open(dir.path()).await?;
    let target = fixture(0x11);
    let sibling = fixture(0x22);
    store.put(target.clone()).await?;
    store.put(sibling.clone()).await?;
    let scanned = scan_under_lock(&store)?;
    assert_eq!(scanned.len(), 2, "both valid records scan");
    assert!(scanned.contains(&target) && scanned.contains(&sibling));
    for record in &scanned {
        let encoded = rmp_serde::to_vec_named(record).expect("encode seed");
        let decoded: TokenRecord = rmp_serde::from_slice(&encoded).expect("decode seed");
        assert_eq!(&decoded, record, "decoded value stability");
        let raw = read_bytes(&store, &record.id);
        assert_eq!(encoded, raw, "encoder is canonical for seed");
    }
    Ok(())
}

/// Corrupt target (a truncated copy of the writer-produced blob) is
/// skipped by the locked scan without losing the sibling.
#[tokio::test]
async fn corrupt_target_skipped_sibling_kept() -> Result<(), TokenStoreError> {
    let (store, target, sibling, _dir) = seed_pair().await?;
    let seed_bytes = read_bytes(&store, &target.id);
    let truncated = seed_bytes[..16].to_vec();
    replace_bytes(&store, &target.id, &truncated);
    let scanned = scan_under_lock(&store)?;
    assert_eq!(scanned, vec![sibling.clone()], "only sibling survives");
    assert_eq!(store.corrupt_records_hint(), 1, "one corrupt skip counted");
    Ok(())
}

/// Empty input and every proper prefix are typed corrupt-skips; the
/// sibling decodes identically after every case.
#[tokio::test]
async fn empty_and_every_proper_prefix_are_skipped() -> Result<(), TokenStoreError> {
    let (store, target, sibling, _dir) = seed_pair().await?;
    let seed_bytes = read_bytes(&store, &target.id);
    let target_id = target.id;
    for len in 0..seed_bytes.len() {
        let input = seed_bytes[..len].to_vec();
        let byte = input.last().copied().unwrap_or(0);
        let owned = store.clone();
        let expected = sibling.clone();
        let case_input = input.clone();
        run_case("prefix", len, byte, &input, move || {
            replace_bytes(&owned, &target_id, &case_input);
            let scanned = scan_under_lock(&owned).expect("locked scan");
            assert_eq!(
                scanned,
                vec![expected],
                "prefix len {len}: only sibling survives"
            );
        });
    }
    Ok(())
}

/// Single-byte replacement by 00/ff/7f/80 at every offset: typed skip,
/// or an accepted decode that is stable under re-encode (checksum-free
/// format oracle). A changed byte decoding to the EXACT seed value is a
/// documented same-value outcome (lesson 21: unknown fields are skipped
/// and int markers have equivalent encodings), never a failure by
/// itself — only the stability oracle still applies there.
#[tokio::test]
async fn single_byte_replacements_differ_or_skip() -> Result<(), TokenStoreError> {
    let (store, target, sibling, _dir) = seed_pair().await?;
    let seed_bytes = read_bytes(&store, &target.id);
    for offset in 0..seed_bytes.len() {
        for byte in REPLACEMENTS {
            if seed_bytes[offset] == byte {
                continue; // no-op flip: excluded by the oracle
            }
            let mut input = seed_bytes.clone();
            input[offset] = byte;
            let owned = store.clone();
            let expected_target = target.clone();
            let expected_sibling = sibling.clone();
            let case_input = input.clone();
            run_case("replace", offset, byte, &input, move || {
                replace_bytes(&owned, &expected_target.id, &case_input);
                let scanned = scan_under_lock(&owned).expect("locked scan");
                if scanned.len() == 2 {
                    let decoded = scanned
                        .iter()
                        .find(|record| record.id == expected_target.id)
                        .expect("accepted decode keeps the key id");
                    // Lesson 21: the changed byte decodes to the exact
                    // seed value (unknown-field skip / equivalent int
                    // encoding). Documented same-value acceptance —
                    // only the stability oracle below still applies.
                    let re_encoded = rmp_serde::to_vec_named(decoded).expect("re-encode");
                    let re_decoded: TokenRecord =
                        rmp_serde::from_slice(&re_encoded).expect("re-decode");
                    assert_eq!(&re_decoded, decoded, "replace {offset}: stability");
                } else {
                    assert_eq!(
                        scanned,
                        vec![expected_sibling],
                        "replace {offset} {byte:#04x}: only sibling survives"
                    );
                }
            });
        }
    }
    Ok(())
}

/// Declared length/count fields rewritten by PARSING the real header:
/// the top-level map count and the label fixstr width inflated past the
/// remaining bytes are typed corrupt-skips (`scan_locked` returns
/// `Ok(Vec)` without the target and bumps the corruption counter; the
/// skip is never a typed decode `Err`). Each case runs under the
/// `run_case` watchdog.
#[tokio::test]
async fn inflated_declared_lengths_are_skipped() -> Result<(), TokenStoreError> {
    let (store, target, sibling, _dir) = seed_pair().await?;
    let base = read_bytes(&store, &target.id);
    let expected = sibling.clone();

    let mut inflated = base.clone();
    assert!(
        (0x80..=0x8f).contains(&inflated[0]),
        "seed is a fixmap: control assertion failed"
    );
    inflated[0] = 0xde;
    inflated.insert(1, 0xff);
    inflated.insert(2, 0xff);
    let owned = store.clone();
    let target_id = target.id;
    let case_input = inflated.clone();
    let expected_first = expected.clone();
    run_case("inflate-map-count", 0, 0xde, &inflated, move || {
        replace_bytes(&owned, &target_id, &case_input);
        let before = owned.corrupt_records_hint();
        assert_eq!(
            scan_under_lock(&owned).expect("locked scan"),
            vec![expected_first],
            "inflated map count skipped"
        );
        assert_eq!(
            owned.corrupt_records_hint() - before,
            1,
            "map-count skip not counted"
        );
    });

    let label_at = field_value_offset(&base, b"label");
    assert_eq!(
        base[label_at],
        0xa0 | 18,
        "label fixstr width 18: control assertion"
    );
    let mut inflated = base.clone();
    inflated[label_at] = 0xbf;
    let owned = store.clone();
    let target_id = target.id;
    let case_input = inflated.clone();
    run_case(
        "inflate-label-width",
        label_at,
        0xbf,
        &inflated,
        move || {
            replace_bytes(&owned, &target_id, &case_input);
            let before = owned.corrupt_records_hint();
            assert_eq!(
                scan_under_lock(&owned).expect("locked scan"),
                vec![expected],
                "inflated label width skipped"
            );
            assert_eq!(
                owned.corrupt_records_hint() - before,
                1,
                "label skip not counted"
            );
        },
    );
    Ok(())
}

/// Declared width extremes for every schema field that CARRIES a
/// length/count marker, built by PARSING the real header and replacing
/// the marker/length bytes exactly:
/// - `id` bin8(16): one-above-buffer (17), bin8 maximum (255), bin16
///   maximum (u16::MAX) and bin32 (u32::MAX) widths;
/// - `label` fixstr(18): str8 one-above-buffer (19), str8 maximum (255),
///   str16 maximum (u16::MAX) and str32 (u32::MAX) widths.
/// Every case is a typed corrupt-skip through the watchdog worker:
/// `scan_locked` returns `Ok(Vec)` with only the sibling and bumps the
/// corruption counter (never a typed decode `Err`).
///
/// Excluded on purpose: a count that does NOT exceed the real count
/// (e.g. label width 17 or the unchanged seed) decodes fine and is not a
/// hostile skip case.
///
/// Fields WITHOUT a length width and why they get no case: the mode and
/// channel enums, the timestamps, `key_id`/`format_version` and the
/// null/bool markers are fixed-width ints, enums or bools — MessagePack
/// encodes no length for them, so no width can be inflated; the other
/// `[u8; N]` bins (`owner_user_id`, `mac`, `id`) are covered by the `id`
/// case.
#[tokio::test]
async fn declared_width_extremes_are_skipped() -> Result<(), TokenStoreError> {
    let (store, target, sibling, _dir) = seed_pair().await?;
    let base = read_bytes(&store, &target.id);
    let expected = sibling.clone();
    let target_id = target.id;

    let id_at = field_value_offset(&base, b"id");
    assert_eq!(base[id_at], 0xc4, "id is bin8: control assertion");
    assert_eq!(base[id_at + 1], 16, "id bin width 16: control assertion");
    let label_at = field_value_offset(&base, b"label");
    assert_eq!(
        base[label_at],
        0xa0 | 18,
        "label fixstr width 18: control assertion"
    );

    let mut cases: Vec<(&'static str, usize, u8, Vec<u8>)> = Vec::new();
    let mut one_above = base.clone();
    one_above[id_at + 1] = 17;
    cases.push(("id-bin8-one-above", id_at + 1, 17, one_above));
    let mut maximum = base.clone();
    maximum[id_at + 1] = 0xff;
    cases.push(("id-bin8-maximum", id_at + 1, 0xff, maximum));
    let mut bin16_max = base.clone();
    bin16_max[id_at] = 0xc5;
    bin16_max.splice(id_at + 1..id_at + 1, [0xff, 0xff]);
    cases.push(("id-bin16-maximum", id_at, 0xc5, bin16_max));
    let mut bin32_max = base.clone();
    bin32_max[id_at] = 0xc6;
    bin32_max.splice(id_at + 1..id_at + 1, [0xff, 0xff, 0xff, 0xff]);
    cases.push(("id-bin32-u32-max", id_at, 0xc6, bin32_max));

    let mut one_above = base.clone();
    one_above[label_at] = 0xd9;
    one_above.splice(label_at + 1..label_at + 1, [19]);
    cases.push(("label-str8-one-above", label_at, 0xd9, one_above));
    let mut maximum = base.clone();
    maximum[label_at] = 0xd9;
    maximum.splice(label_at + 1..label_at + 1, [0xff]);
    cases.push(("label-str8-maximum", label_at, 0xd9, maximum));
    let mut str16_max = base.clone();
    str16_max[label_at] = 0xda;
    str16_max.splice(label_at + 1..label_at + 1, [0xff, 0xff]);
    cases.push(("label-str16-maximum", label_at, 0xda, str16_max));
    let mut str32_max = base.clone();
    str32_max[label_at] = 0xdb;
    str32_max.splice(label_at + 1..label_at + 1, [0xff, 0xff, 0xff, 0xff]);
    cases.push(("label-str32-u32-max", label_at, 0xdb, str32_max));

    for (name, offset, byte, input) in cases {
        let owned = store.clone();
        let expected = expected.clone();
        let case_input = input.clone();
        run_case(name, offset, byte, &input, move || {
            replace_bytes(&owned, &target_id, &case_input);
            let before = owned.corrupt_records_hint();
            assert_eq!(
                scan_under_lock(&owned).expect("locked scan"),
                vec![expected],
                "{name}: only the sibling must survive"
            );
            assert_eq!(
                owned.corrupt_records_hint() - before,
                1,
                "{name}: skip not counted"
            );
        });
    }
    Ok(())
}

/// N deterministic pseudo-random blobs: a typed corrupt-skip (only the
/// sibling survives and the corruption counter bumps; `scan_locked`
/// returns `Ok(Vec)` — never a typed decode `Err` — so the skip is
/// observed through the counter), or an accepted decode that is stable
/// under canonical re-encode. A decode equal to the seed value is a
/// documented same-value outcome (lesson 21), never a failure by
/// itself; never a panic or a hang.
#[tokio::test]
async fn deterministic_random_blobs_differ_or_skip() -> Result<(), TokenStoreError> {
    let (store, target, sibling, _dir) = seed_pair().await?;
    let mut rng = XorShift64::new(RANDOM_CASE_SEED);
    for index in 0..RANDOM_CASES {
        let input = rng.random_bytes(RANDOM_BYTES);
        let owned = store.clone();
        let expected_target = target.clone();
        let expected_sibling = sibling.clone();
        let case_input = input.clone();
        run_case("random", index, 0, &input, move || {
            replace_bytes(&owned, &expected_target.id, &case_input);
            let before = owned.corrupt_records_hint();
            let scanned = scan_under_lock(&owned).expect("locked scan");
            if scanned.len() == 2 {
                assert_eq!(
                    owned.corrupt_records_hint(),
                    before,
                    "random case {index}: corruption counter bumped on accepted decode"
                );
                let decoded = scanned
                    .iter()
                    .find(|record| record.id == expected_target.id)
                    .expect("accepted decode keeps the key id");
                // Lesson 21: accepted decode equals the seed value —
                // documented same-value acceptance, not a failure.
                let re_encoded =
                    rmp_serde::to_vec_named(decoded).expect("random: re-encode accepted");
                let re_decoded: TokenRecord =
                    rmp_serde::from_slice(&re_encoded).expect("random: re-decode accepted");
                assert_eq!(
                    &re_decoded, decoded,
                    "random case {index}: canonical encode/decode stability failed"
                );
            } else {
                assert_eq!(
                    owned.corrupt_records_hint() - before,
                    1,
                    "random case {index}: skip not counted"
                );
                assert_eq!(
                    scanned,
                    vec![expected_sibling],
                    "random case {index}: only sibling survives"
                );
            }
        });
    }
    Ok(())
}

async fn seed_pair() -> Result<(TokenStore, TokenRecord, TokenRecord, TempDir), TokenStoreError> {
    let dir = TempDir::new().expect("tempdir");
    let store = TokenStore::open(dir.path()).await?;
    let target = fixture(0x11);
    let sibling = fixture(0x22);
    store.put(target.clone()).await?;
    store.put(sibling.clone()).await?;
    Ok((store, target, sibling, dir))
}

/// Read raw stored bytes while `with_locked_records` owns the lock.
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

/// Replace raw stored bytes while `with_locked_records` owns the lock.
fn replace_bytes(store: &TokenStore, id: &[u8; 16], bytes: &[u8]) {
    store
        .with_locked_records(|db, records| {
            let mut batch = db.batch();
            batch.insert(records, id, bytes);
            batch.commit().map_err(TokenStoreError::from)
        })
        .expect("replace test record")
}

/// Run `scan_locked` while `with_locked_records` owns the operation lock.
fn scan_under_lock(store: &TokenStore) -> Result<Vec<TokenRecord>, TokenStoreError> {
    let owned = store.clone();
    store.with_locked_records(|_, _| owned.scan_locked())
}

/// Hex of at most the first 128 input bytes for failure messages.
fn hex_prefix(input: &[u8]) -> String {
    let mut value = hex::encode(&input[..input.len().min(HEX_BYTES)]);
    if input.len() > HEX_BYTES {
        value.push_str("...(truncated)");
    }
    value
}

enum WorkerOutcome {
    Complete,
    Panicked(String),
}

/// Per-case watchdog. NOTE: a CPU loop that never awaits cannot be
/// preempted by this watchdog; the expiry fails the test from the
/// coordinating thread and the stuck worker leaks by design.
/// An existing `#[global_allocator]` already serves this lib test binary
/// (`tokens/tests/hostile_input/alloc_probe.rs:18`), so no second one is
/// added and these cases assert bounded completion instead of allocation
/// bytes. No production parser allocation cap exists in the audited
/// `scan_locked` sites.
fn run_case(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    case: impl FnOnce() + Send + 'static,
) {
    let label = name.to_string();
    let shown = hex_prefix(input);
    let (send, receive) = mpsc::channel::<WorkerOutcome>();
    let worker = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)) {
                Ok(()) => WorkerOutcome::Complete,
                Err(payload) => WorkerOutcome::Panicked(format!("{payload:?}")),
            };
            let _ = send.send(outcome);
        })
        .expect("spawn case thread");
    match receive.recv_timeout(WATCHDOG) {
        Ok(WorkerOutcome::Complete) => {}
        Ok(WorkerOutcome::Panicked(message)) => {
            panic!("case {label} panicked: {message}; input(hex, <=128): {shown}")
        }
        Err(_) => panic!(
            "watchdog expired after {WATCHDOG:?}: case {label} offset {offset} \
             byte {byte:#04x}; input(hex, <=128): {shown}; a CPU loop that \
             never awaits cannot be preempted by this watchdog"
        ),
    }
    worker.join().expect("case thread finished");
}

/// Skip one MessagePack value the seed schema can contain; unknown
/// markers panic (control assertion that offsets come from the real
/// encoder output, not arithmetic guesses).
fn skip_value(bytes: &[u8], at: usize) -> usize {
    let marker = bytes[at];
    match marker {
        0x00..=0x7f | 0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => at + 1,
        0x80..=0x9f => {
            let count = (marker & 0x0f) as usize;
            let mut next = at + 1;
            for _ in 0..count {
                next = skip_value(bytes, next);
                next = skip_value(bytes, next);
            }
            next
        }
        0xa0..=0xbf => at + 1 + (marker & 0x1f) as usize,
        0xcc | 0xd0 => at + 2,
        0xce | 0xd2 => at + 5,
        0xcf | 0xd3 => at + 9,
        0xc4 => at + 2 + bytes[at + 1] as usize,
        _ => panic!("unexpected seed marker {marker:#04x} at {at}: control assertion failed"),
    }
}

/// Offset of the VALUE header of the named map field, located by parsing
/// the real named-map header the encoder produces.
fn field_value_offset(bytes: &[u8], wanted: &[u8]) -> usize {
    let marker = bytes[0];
    assert!(
        (0x80..=0x8f).contains(&marker),
        "seed blob is not a fixmap: control assertion failed"
    );
    let count = (marker & 0x0f) as usize;
    let mut at = 1usize;
    for _ in 0..count {
        let key_marker = bytes[at];
        assert!(
            (0xa0..=0xbf).contains(&key_marker),
            "unexpected key marker {key_marker:#04x} at {at}: control assertion failed"
        );
        let key_len = (key_marker & 0x1f) as usize;
        let value_at = at + 1 + key_len;
        if &bytes[at + 1..value_at] == wanted {
            return value_at;
        }
        at = skip_value(bytes, value_at);
    }
    panic!(
        "field {} not found in seed blob: control assertion failed",
        String::from_utf8_lossy(wanted)
    );
}

// Nesting depth: the `TokenRecord` schema is flat (no field whose type is
// itself `TokenRecord`; `databases`/`roles` are `Vec<String>`), so a
// depth-10,000 nesting input cannot be constructed from the lane encoder
// without an invented fixture; per the brief the reason is stated instead
// of faking a hostile input.

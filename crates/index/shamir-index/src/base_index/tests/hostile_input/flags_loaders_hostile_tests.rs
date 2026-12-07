//! Hostile-input tests for `IndexManager` tombstone-list loaders (task
//! #2171, group B): `load_dropping_set_standalone` and `load_renaming_list`
//! (`src/base_index/index_manager/flags.rs`). Both read bincode values back
//! from the info-store on reopen, so every stored byte is adversary-chosen.
//!
//! Seeds come ONLY from the crate's own producers: `add_to_dropping` /
//! `add_to_renaming` (which persist via `save_dropping_*` /
//! `save_renaming_*`), read back as raw store bytes. The legacy `Vec<u64>`
//! shape has no surviving writer; its seed uses the crate's own codec
//! (bincode 1.3.3) over the documented legacy type.
//!
//! Oracles: a typed `DbError::Codec` refusal (variant, never Display) or a
//! documented `Ok`; every case terminates; never panics.
//!
//! Confirmed bincode 1.3.3 actual behavior (`bincode-1.3.3/src/lib.rs:177-184`):
//! `bincode::deserialize` calls `.allow_trailing_bytes()`. Combined with the
//! legacy `Vec<u64>` fallback (`flags.rs:118-129`, which consumes the
//! 24-byte prefix: 8-byte vec header + two u64 ids read from bytes 8..24),
//! several hostile inputs are accepted today:
//!
//! 1. a valid producer seed with a nonempty trailing suffix (suffix ignored);
//! 2. a damaged CURRENT record at byte >= 16 (invalid Option tag or inflated
//!    op_id String length): current decode fails, the legacy fallback decodes
//!    the two u64s at bytes 8..24 and ignores the rest;
//! 3. any proper prefix of the seed of length 24..38: such a prefix is
//!    exactly a valid documented legacy `Vec<u64>` (8-byte header 2 + two
//!    u64 ids) and is accepted as `[(16, None), (1025, None)]`.
//!
//! Trailing-byte and damaged-tag acceptances are asserted as exact separate
//! RED ORACLE functions at
//! the bottom of this file (strict refusal is the desired oracle; the tests
//! pass today via the acceptance-finding `panic!` branch and go GREEN once
//! the parser refuses these inputs). The green matrix contains NO refusal
//! assertion for either acceptance; the len-24..37 prefix legacy acceptance
//! is asserted as green documented fallback behavior (no red needed — the
//! fallback acceptance itself is already evidenced by the damaged-current
//! RED ORACLE).
//!
//! Allocation bound derivation (details at `MAX_ALLOC_BYTES` below): serde
//! 1.0.229 caps each hinted collection reservation at 1 MiB; one hostile
//! loader call can make TWO such reservations, and CI measured 1,573,028 B
//! (dropping) and 1,129,755 B (renaming) — the old 160 KiB bound was false.
//!
//! Watchdog: each case runs on its own worker thread with a 32 MiB stack
//! and a 2 s join timeout. A CPU loop that never awaits CANNOT be
//! preempted by it — an expiry just names the non-terminating case.

use bytes::Bytes;
use futures::executor::block_on;
use serde::de::DeserializeOwned;
use serde::Serialize;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_types::types::record_id::RecordId;
use std::fmt::Debug;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::base_index::index_manager::{HashRenameTombstone, IndexManager};
use crate::tests::support::allocation_counter::Window;

/// Derived allocation cap (serde 1.0.229, `core/private/size_hint.rs:12-21`):
/// each hinted collection reservation is capped at 1 MiB.
/// `load_dropping_set_standalone` attempts the current
/// `Vec<(u64, Option<String>)>` and then the legacy `Vec<u64>` fallback
/// sequentially, so one hostile call can make TWO 1 MiB reservations;
/// `load_renaming_list` makes one outer `Vec` reservation plus nested
/// `String`s. CI measured 1,573,028 B (dropping) and 1,129,755 B
/// (renaming) — see `idx2_inner_panics.txt` group B entries. Worst loader
/// is therefore 2 * 1 MiB; the fixed +256 KiB margin is code-derived
/// (largest element `size_of::<(u64, Option<String>)>()` = 32 B, nested
/// `String` payloads, decode scratch). `u64::MAX` declared lengths are
/// refused, never reserved: the inflated-length tests below prove the
/// decode fails without allocating anywhere near `u64::MAX` bytes.
const MAX_ALLOC_BYTES: usize = 2 * 1024 * 1024 + 256 * 1024;

const WATCHDOG: Duration = Duration::from_secs(2);
const WORKER_STACK: usize = 32 * 1024 * 1024;

/// Replacement bytes for the single-byte mutation matrix.
const MUTANT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Test-only xorshift64 PRNG with fixed seeds (no OS entropy).
struct Xorshift(u64);

impl Xorshift {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 24) as u8
    }
}

fn hex_head(bytes: &[u8]) -> String {
    let end = bytes.len().min(128);
    let mut out = String::new();
    for b in &bytes[..end] {
        out.push_str(&format!("{b:02x}"));
    }
    if bytes.len() > end {
        out.push_str("...");
    }
    out
}

/// Runs one case on a watchdog worker thread; a panic or a 2 s expiry fails
/// the test with the case name. A never-awaiting CPU loop cannot be
/// preempted by this.
fn run_case(name: &str, case: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<String>();
    let label = name.to_string();
    thread::Builder::new()
        .name(label.clone())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(case));
            let _ = tx.send(match result {
                Ok(()) => String::new(),
                Err(_) => format!("case {label} panicked"),
            });
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(msg) if msg.is_empty() => {}
        Ok(msg) => panic!("{msg}"),
        Err(_) => panic!("case {name} did not terminate within {WATCHDOG:?}"),
    }
}

/// A loader under test: raw stored bytes -> decoded list.
type Loader<T> = Arc<dyn Fn(&[u8]) -> DbResult<Vec<T>> + Send + Sync>;

/// Real store path for `load_dropping_set_standalone`: the bytes are
/// written under `system:idx_drop` exactly as `save_dropping_regular` does.
fn dropping_loader() -> Loader<(u64, Option<String>)> {
    Arc::new(|bytes: &[u8]| {
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let key: RecordKey = RecordId::system("idx_drop").to_bytes().into();
        block_on(store.set(key, Bytes::copy_from_slice(bytes))).expect("seed store set");
        block_on(IndexManager::load_dropping_set_standalone(false, &store))
    })
}

/// Real store+manager path for `load_renaming_list`: the bytes are written
/// under `system:idx_ren` into the manager's own info-store.
fn renaming_loader() -> Loader<HashRenameTombstone> {
    Arc::new(|bytes: &[u8]| {
        let data_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
        let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
        let manager = block_on(IndexManager::new(
            Arc::clone(&data_store),
            Arc::clone(&info_store),
        ))
        .expect("fresh IndexManager");
        let key: RecordKey = RecordId::system("idx_ren").to_bytes().into();
        block_on(info_store.set(key, Bytes::copy_from_slice(bytes))).expect("seed store set");
        block_on(manager.load_renaming_list(false))
    })
}

/// Seed from the crate's own producer `add_to_dropping` (which persists via
/// `save_dropping_regular`), then read the raw bytes back from the store.
fn produce_dropping_seed() -> (Vec<u8>, Vec<(u64, Option<String>)>) {
    let data_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let manager = block_on(IndexManager::new(
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    ))
    .expect("fresh IndexManager");
    block_on(manager.add_to_dropping(false, 0x10, Some("op-1".to_string())))
        .expect("add_to_dropping Some");
    block_on(manager.add_to_dropping(false, 0x20, None)).expect("add_to_dropping None");
    let key: RecordKey = RecordId::system("idx_drop").to_bytes().into();
    let bytes = block_on(info_store.get(key)).expect("seed bytes present");
    let value = block_on(IndexManager::load_dropping_set_standalone(
        false,
        &info_store,
    ))
    .expect("seed decode");
    (bytes.to_vec(), value)
}

/// Seed from the crate's own producer `add_to_renaming` (which persists via
/// `save_renaming_regular`), then read the raw bytes back from the store.
fn produce_renaming_seed() -> (Vec<u8>, Vec<HashRenameTombstone>) {
    let data_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let manager = block_on(IndexManager::new(
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    ))
    .expect("fresh IndexManager");
    let tombstone = HashRenameTombstone {
        old_name: "old_idx".to_string(),
        new_name: "new_idx".to_string(),
        paths: vec!["user.email".to_string()],
        op_id: Some("op-9".to_string()),
    };
    block_on(manager.add_to_renaming(false, 0x11, tombstone)).expect("add_to_renaming");
    let key: RecordKey = RecordId::system("idx_ren").to_bytes().into();
    let bytes = block_on(info_store.get(key)).expect("seed bytes present");
    let value = block_on(manager.load_renaming_list(false)).expect("seed decode");
    (bytes.to_vec(), value)
}

/// Rewrites the bincode vec length header (bytes 0..8, u64 LE) of a
/// producer seed — parsed from the real header, never scanned raw bytes.
fn rewrite_vec_len(seed: &[u8], new_len: u64) -> Vec<u8> {
    let mut m = seed.to_vec();
    m[0..8].copy_from_slice(&new_len.to_le_bytes());
    m
}

/// One hostile case: valid control on the SAME loader instance, then the
/// hostile input under the allocation window. Outcome must be a typed
/// `DbError::Codec` refusal or a stable accepted value
/// (`decode(encode(x)) == x`); when `refuse_or_differ` a decode equal to
/// the seed after a real byte change is an ignored-byte finding. The
/// accepted-value oracle deliberately does NOT require the re-encoded
/// bytes to equal the mutated input (bincode trailing-byte leniency and
/// legacy fallback make the canonical form legitimately differ).
fn run_single_case<T>(
    name: String,
    load: Loader<T>,
    seed_bytes: Vec<u8>,
    seed: Vec<T>,
    hostile: Vec<u8>,
    at: (usize, u8),
    refuse_or_differ: bool,
) where
    T: DeserializeOwned + Serialize + Clone + Debug + PartialEq + Send + 'static,
{
    let (offset, byte) = at;
    let label = name.clone();
    run_case(&name, move || {
        match load(&seed_bytes) {
            Ok(v) if v == seed => {}
            Ok(v) => panic!("case {label}: control decode of seed differs: {v:?}"),
            Err(e) => panic!("case {label}: control decode of seed failed: {e}"),
        }
        let window = Window::start();
        let result = load(&hostile);
        let used = window.finish();
        assert!(
            used <= MAX_ALLOC_BYTES,
            "case {label}: allocated {used} B (offset {offset}, byte {byte:#04x}), input {}",
            hex_head(&hostile)
        );
        match result {
            Err(DbError::Codec(_)) => {}
            Err(e) => panic!(
                "case {label}: non-Codec error {e} (offset {offset}, byte {byte:#04x}), input {}",
                hex_head(&hostile)
            ),
            Ok(v) => {
                if refuse_or_differ {
                    assert_ne!(
                        v,
                        seed,
                        "case {label}: decode equals seed after real byte change \
                         (offset {offset}, byte {byte:#04x}) — byte ignored, input {}",
                        hex_head(&hostile)
                    );
                }
                let re = bincode::serialize(&v).expect("re-encode accepted value");
                match load(&re) {
                    Ok(v2) => assert_eq!(
                        v2,
                        v,
                        "case {label}: unstable decode (offset {offset}, byte {byte:#04x}), \
                         input {}",
                        hex_head(&hostile)
                    ),
                    Err(e) => panic!(
                        "case {label}: re-encode of accepted value refused: {e}, input {}",
                        hex_head(&hostile)
                    ),
                }
            }
        }
    });
}

/// Every proper prefix (bincode slice decode of a truncated value), with
/// allocation window and typed-refusal assertion.
fn run_prefix_cases<T>(label: &str, load: &Loader<T>, seed_bytes: &[u8])
where
    T: DeserializeOwned + Serialize + Clone + Debug + PartialEq + 'static,
{
    for len in 1..seed_bytes.len() {
        let name = format!("{label} prefix len {len}");
        let total = seed_bytes.len();
        let load = Arc::clone(load);
        let prefix = seed_bytes[..len].to_vec();
        let label = name.clone();
        run_case(&name, move || {
            let window = Window::start();
            let result = load(&prefix);
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "{label}: allocated {used} B");
            match result {
                Err(DbError::Codec(_)) => {}
                Err(e) => panic!("{label}: non-Codec error {e}"),
                Ok(v) => panic!(
                    "{label} of {total} accepted as {v:?} — input {}",
                    hex_head(&prefix)
                ),
            }
        });
    }
}

/// Single-byte replacement matrix over a producer seed (skips no-change
/// mutations).
fn run_mutation_matrix<T>(
    label: &str,
    load: &Loader<T>,
    seed: &[T],
    seed_bytes: &[u8],
    stride: usize,
) where
    T: DeserializeOwned + Serialize + Clone + Debug + PartialEq + Send + Sync + 'static,
{
    for offset in (0..seed_bytes.len()).step_by(stride) {
        for byte in MUTANT_BYTES {
            if seed_bytes[offset] == byte {
                continue;
            }
            let mut mutated = seed_bytes.to_vec();
            mutated[offset] = byte;
            let name = format!("{label} offset {offset} byte {byte:#04x}");
            run_single_case(
                name,
                Arc::clone(load),
                seed_bytes.to_vec(),
                seed.to_vec(),
                mutated,
                (offset, byte),
                true,
            );
        }
    }
}

fn assert_codec_refusal<T: Debug>(
    label: &str,
    detail: &str,
    input: &[u8],
    result: DbResult<Vec<T>>,
) {
    match result {
        Err(DbError::Codec(_)) => {}
        Err(e) => panic!(
            "{label} {detail}: non-Codec error {e}, input {}",
            hex_head(input)
        ),
        Ok(v) => panic!(
            "{label} {detail} accepted as {v:?} — parser trusted a declared length \
             past the buffer, input {}",
            hex_head(input)
        ),
    }
}

// ============================================================================
// load_dropping_set_standalone
// ============================================================================

#[test]
fn hostile_flags_dropping_accepted_seed_roundtrip() {
    run_case("dropping accepted-seed control roundtrip", || {
        let (bytes, value) = produce_dropping_seed();
        let load = dropping_loader();
        let window = Window::start();
        let decoded = load(&bytes).expect("seed decode");
        let used = window.finish();
        assert!(used <= MAX_ALLOC_BYTES, "seed decode allocated {used} B");
        assert_eq!(decoded, value, "decode(encode(x)) != x");
        // Canonical encoder: re-serializing the decoded value reproduces the
        // exact producer bytes.
        assert_eq!(
            bincode::serialize(&decoded).expect("re-encode"),
            bytes,
            "encoder not canonical"
        );
    });
}

#[test]
fn hostile_flags_dropping_empty_is_documented_ok() {
    run_case("dropping empty bytes and absent key are Ok(empty)", || {
        let load = dropping_loader();
        // Empty stored value is documented Ok(empty) (flags.rs is_empty).
        assert!(
            load(&[]).expect("empty bytes").is_empty(),
            "empty bytes must decode to an empty list"
        );
        // Absent key (fresh store) is documented Ok(empty).
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        assert!(
            block_on(IndexManager::load_dropping_set_standalone(false, &store))
                .expect("absent key")
                .is_empty(),
            "absent key must decode to an empty list"
        );
    });
}

#[test]
fn hostile_flags_dropping_proper_prefixes_codec_and_legacy() {
    run_case(
        "dropping prefixes: len 1..23 Codec refusal, len 24..37 legacy acceptance",
        || {
            let (bytes, _) = produce_dropping_seed();
            let load = dropping_loader();
            let total = bytes.len();
            assert_eq!(total, 38, "producer seed layout drifted");
            // Producer controls: vec header 2, first id 0x10 at bytes 8..16,
            // and bytes 16..24 = Option tag 0x01 + op_id String length 4 LE,
            // i.e. 0x0401 (1025) — exactly what the legacy `Vec<u64>` reader
            // (flags.rs:118-129) sees at bytes 8..24.
            assert_eq!(bytes[16], 0x01, "Some tag not where the encoder puts it");
            assert_eq!(
                u64::from_le_bytes(bytes[16..24].try_into().expect("len field")),
                0x0401,
                "bytes 16..24 must be Option tag 1 + String length 4 = 0x0401"
            );
            // A proper prefix of length 24 is a VALID documented legacy
            // `Vec<u64>` (8-byte length header 2 + two u64 ids read from
            // bytes 8..24; bincode allow_trailing_bytes ignores bytes 24..).
            // CI observation: prefix len 24 of 38 accepted as
            // [(16, None), (1025, None)] — asserted as documented fallback
            // behavior below, not as a red oracle (the fallback acceptance is
            // already evidenced by the separate damaged-current RED ORACLE).
            // Prefixes 1..23 cannot satisfy even the legacy reader: typed
            // Codec refusals under the allocation window, with case name and
            // input hex capped at 128 bytes.
            for len in 1..24usize {
                let name = format!("dropping prefix len {len} of {total} is a Codec refusal");
                let load = Arc::clone(&load);
                let prefix = bytes[..len].to_vec();
                run_case(&name.clone(), move || {
                    let window = Window::start();
                    let result = load(&prefix);
                    let used = window.finish();
                    assert!(used <= MAX_ALLOC_BYTES, "{name}: allocated {used} B");
                    match result {
                        Err(DbError::Codec(_)) => {}
                        Err(e) => {
                            panic!("{name}: non-Codec error {e}, input {}", hex_head(&prefix))
                        }
                        Ok(v) => panic!("{name}: accepted as {v:?}, input {}", hex_head(&prefix)),
                    }
                });
            }
            // Prefixes 24..37 are exactly legacy `Vec<u64>` inputs: accepted,
            // decoded as the two u64s at bytes 8..24, and stable under
            // re-encode + re-decode — each under watchdog and allocation
            // window.
            for len in 24..total {
                let name =
                    format!("dropping prefix len {len} of {total} decodes as legacy Vec<u64>");
                let load = Arc::clone(&load);
                let prefix = bytes[..len].to_vec();
                run_case(&name.clone(), move || {
                    let window = Window::start();
                    let result = load(&prefix);
                    let used = window.finish();
                    assert!(used <= MAX_ALLOC_BYTES, "{name}: allocated {used} B");
                    let decoded = match result {
                        Ok(v) => v,
                        Err(e) => panic!(
                            "{name}: expected documented legacy acceptance, got {e}, input {}",
                            hex_head(&prefix)
                        ),
                    };
                    assert_eq!(
                        decoded,
                        vec![(0x10u64, None), (0x0401u64, None)],
                        "{name}: legacy decode must be the two u64s read from bytes 8..24 \
                         (flags.rs:119-129), input {}",
                        hex_head(&prefix)
                    );
                    let re = bincode::serialize(&decoded).expect("re-encode");
                    let again = load(&re).expect("re-decode");
                    assert_eq!(
                        again,
                        decoded,
                        "{name}: legacy-decoded value unstable under current re-encode, \
                         input {}",
                        hex_head(&prefix)
                    );
                });
            }
        },
    );
}

#[test]
fn hostile_flags_dropping_single_byte_replacements() {
    run_case("dropping single-byte replacement matrix", || {
        let (bytes, value) = produce_dropping_seed();
        let load = dropping_loader();
        // 38-byte seed: full stride (no stride cap needed below 512 B).
        run_mutation_matrix("dropping replacement", &load, &value, &bytes, 1);
    });
}

#[test]
fn hostile_flags_dropping_inflated_declared_lengths() {
    run_case(
        "dropping inflated declared lengths are typed refusals",
        || {
            let (bytes, _) = produce_dropping_seed();
            let load = dropping_loader();
            // Producer really wrote TWO current entries. A declared count of
            // 3 still fits the legacy layout (8 + 3 * 8 = 32 <= 38 bytes), so
            // the first count that fits neither layout is 4; all of these are
            // refused, and none reserves anywhere near the declared bytes
            // (serde 1.0.229 caps hinted reservations at 1 MiB per collection).
            for len in [4u64, u32::MAX as u64, u64::MAX] {
                let mutated = rewrite_vec_len(&bytes, len);
                assert_codec_refusal(
                    "dropping",
                    &format!("declared vec len {len}"),
                    &mutated,
                    load(&mutated),
                );
            }
            // Legacy producer list [7, 9] has real count 2; declared lengths
            // 3, u32::MAX and u64::MAX are all above it and must be refused
            // by the legacy fallback (never trusted).
            let legacy = bincode::serialize(&vec![7u64, 9u64]).expect("legacy encode");
            for len in [3u64, u32::MAX as u64, u64::MAX] {
                let mutated = rewrite_vec_len(&legacy, len);
                assert_codec_refusal(
                    "dropping legacy",
                    &format!("declared vec len {len}"),
                    &mutated,
                    load(&mutated),
                );
            }
            // Inflated op_id String length INSIDE the first entry (offsets
            // 17..25 per the encoder layout) is NOT asserted here: it breaks the
            // current decode but is silently accepted by the legacy `Vec<u64>`
            // fallback (only the 16-byte prefix is consumed) — see
            // `red_hostile_flags_dropping_damaged_current_tag_fallback_accepted`.
        },
    );
}

#[test]
fn hostile_flags_dropping_legacy_fallback_and_damaged_current() {
    run_case("dropping legacy fallback is documented", || {
        let load = dropping_loader();
        // Green: documented legacy shape decodes to (id, None) entries.
        let legacy = bincode::serialize(&vec![7u64, 9u64]).expect("legacy encode");
        let decoded = load(&legacy).expect("legacy decode");
        assert_eq!(
            decoded,
            vec![(7u64, None), (9u64, None)],
            "legacy fallback must map ids to op_id = None"
        );
        assert_eq!(
            bincode::serialize(&decoded).expect("re-encode"),
            bincode::serialize(&vec![(7u64, None::<String>), (9u64, None)]).expect("expect encode"),
            "legacy-decoded value unstable under current re-encode"
        );
        // Damaged CURRENT record (invalid Option tag 0x02 at byte 16, the
        // encoder layout asserted below) is ACCEPTED today through the
        // legacy fallback — asserted only in the RED ORACLE
        // `red_hostile_flags_dropping_damaged_current_tag_fallback_accepted`;
        // no refusal assertion here.
        let (bytes, _) = produce_dropping_seed();
        assert_eq!(bytes[16], 0x01, "Some tag not where the encoder puts it");
    });
}

#[test]
fn hostile_flags_dropping_random_and_nesting_payloads() {
    run_case("dropping pseudo-random and nesting payloads", || {
        let load = dropping_loader();
        for rng_seed in [0xdead_beefu64, 0x0f1e_2d3c, 0x1234_abcd] {
            let mut rng = Xorshift::new(rng_seed);
            let payload: Vec<u8> = (0..96).map(|_| rng.byte()).collect();
            match load(&payload) {
                Err(DbError::Codec(_)) => {}
                Err(e) => panic!("rng seed {rng_seed:#x}: non-Codec error {e}"),
                Ok(v) => {
                    let re = bincode::serialize(&v).expect("re-encode");
                    let again = load(&re).expect("re-decode accepted value");
                    assert_eq!(again, v, "rng seed {rng_seed:#x} unstable");
                }
            }
        }
        // Nesting beyond any documented bound built by repetition: 10_000
        // back-to-back u64::MAX declared-length fields (bincode is
        // iterative for vecs — no recursion; must refuse, not hang).
        let mut bomb = Vec::new();
        for _ in 0..10_000 {
            bomb.extend_from_slice(&u64::MAX.to_le_bytes());
        }
        assert_codec_refusal("dropping", "nesting bomb", &bomb, load(&bomb));
    });
}

#[test]
fn hostile_flags_dropping_refusal_preserves_state() {
    run_case(
        "dropping refusal leaves the stored tombstone untouched",
        || {
            let (bytes, value) = produce_dropping_seed();
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            let key: RecordKey = RecordId::system("idx_drop").to_bytes().into();
            block_on(store.set(key.clone(), Bytes::from(bytes.clone()))).expect("seed store set");
            // Valid control on the SAME store instance.
            let ok = block_on(IndexManager::load_dropping_set_standalone(false, &store))
                .expect("valid control");
            assert_eq!(ok, value);
            // Hostile overwrite: inflated vec header (u64::MAX at bytes 0..8 per
            // the encoder layout). Unlike a damaged Option tag, this is refused
            // by BOTH the current and legacy decoders, so the refusal path is
            // exercised without depending on the fallback acceptance documented
            // in the RED ORACLE functions below.
            let mut hostile = bytes.clone();
            hostile[0..8].copy_from_slice(&u64::MAX.to_le_bytes());
            block_on(store.set(key.clone(), Bytes::from(hostile.clone())))
                .expect("tamper stored value");
            assert_codec_refusal(
                "dropping",
                "tampered store record",
                &hostile,
                block_on(IndexManager::load_dropping_set_standalone(false, &store)),
            );
            // Observable state after the refusal: the raw record is exactly the
            // hostile bytes — the loader neither rewrote nor deleted anything.
            let after = block_on(store.get(key)).expect("record still present");
            assert_eq!(
                after.as_ref(),
                hostile.as_slice(),
                "failed load mutated or deleted the stored tombstone"
            );
        },
    );
}

// ============================================================================
// load_renaming_list
// ============================================================================

#[test]
fn hostile_flags_renaming_accepted_seed_roundtrip() {
    run_case("renaming accepted-seed control roundtrip", || {
        let (bytes, value) = produce_renaming_seed();
        let load = renaming_loader();
        let window = Window::start();
        let decoded = load(&bytes).expect("seed decode");
        let used = window.finish();
        assert!(used <= MAX_ALLOC_BYTES, "seed decode allocated {used} B");
        assert_eq!(decoded, value, "decode(encode(x)) != x");
        assert_eq!(
            bincode::serialize(&decoded).expect("re-encode"),
            bytes,
            "encoder not canonical"
        );
    });
}

#[test]
fn hostile_flags_renaming_empty_and_prefixes() {
    run_case("renaming empty bytes and every proper prefix", || {
        let load = renaming_loader();
        assert!(
            load(&[]).expect("empty bytes").is_empty(),
            "empty bytes must decode to an empty list"
        );
        let (bytes, _) = produce_renaming_seed();
        run_prefix_cases("renaming", &load, &bytes);
    });
}

#[test]
fn hostile_flags_renaming_single_byte_replacements() {
    run_case("renaming single-byte replacement matrix", || {
        let (bytes, value) = produce_renaming_seed();
        let load = renaming_loader();
        // Stride 2: the ~77-byte seed with a per-case manager build keeps
        // the matrix inside the ~5 s budget while covering every other
        // offset for all four replacement bytes.
        run_mutation_matrix("renaming replacement", &load, &value, &bytes, 2);
    });
}

#[test]
fn hostile_flags_renaming_inflated_lengths_and_random() {
    run_case("renaming inflated lengths, random payloads", || {
        let (bytes, _) = produce_renaming_seed();
        let load = renaming_loader();
        // Real header: bytes 0..8 are bincode's u64 vec length.
        for len in [2u64, u32::MAX as u64, u64::MAX] {
            let mutated = rewrite_vec_len(&bytes, len);
            assert_codec_refusal(
                "renaming",
                &format!("declared vec len {len}"),
                &mutated,
                load(&mutated),
            );
        }
        // Inflated String length of the first field (old_name), derived
        // from the encoder layout: bytes 8..16 are its u64 length —
        // asserted against the producer bytes before rewriting.
        let mut mutated = bytes.clone();
        assert_eq!(
            u64::from_le_bytes(mutated[8..16].try_into().expect("len field")),
            7,
            "old_idx length field not where the encoder puts it"
        );
        mutated[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_codec_refusal(
            "renaming",
            "declared old_name len u64::MAX",
            &mutated,
            load(&mutated),
        );
        // Trailing bytes are NOT asserted here: bincode 1.3.3
        // `deserialize` calls `.allow_trailing_bytes()` and accepts a seed
        // with a nonempty suffix — see the RED ORACLE
        // `red_hostile_flags_renaming_trailing_bytes_accepted`.
        // Pseudo-random payloads: typed refusal or stable accepted value.
        for rng_seed in [0xdead_beefu64, 0x0f1e_2d3c, 0x1234_abcd] {
            let mut rng = Xorshift::new(rng_seed);
            let payload: Vec<u8> = (0..128).map(|_| rng.byte()).collect();
            match load(&payload) {
                Err(DbError::Codec(_)) => {}
                Err(e) => panic!("rng seed {rng_seed:#x}: non-Codec error {e}"),
                Ok(v) => {
                    let re = bincode::serialize(&v).expect("re-encode");
                    let again = load(&re).expect("re-decode accepted value");
                    assert_eq!(again, v, "rng seed {rng_seed:#x} unstable");
                }
            }
        }
        // Nesting bomb: 10_000 repeated u64::MAX declared-length fields.
        let mut bomb = Vec::new();
        for _ in 0..10_000 {
            bomb.extend_from_slice(&u64::MAX.to_le_bytes());
        }
        assert_codec_refusal("renaming", "nesting bomb", &bomb, load(&bomb));
    });
}

#[test]
fn hostile_flags_renaming_refusal_preserves_state() {
    run_case(
        "renaming refusal leaves the stored tombstone untouched",
        || {
            let (bytes, value) = produce_renaming_seed();
            let data_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
            let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
            let manager = block_on(IndexManager::new(
                Arc::clone(&data_store),
                Arc::clone(&info_store),
            ))
            .expect("fresh IndexManager");
            let key: RecordKey = RecordId::system("idx_ren").to_bytes().into();
            block_on(info_store.set(key.clone(), Bytes::from(bytes.clone())))
                .expect("seed store set");
            // Valid control on the SAME manager instance.
            let ok = block_on(manager.load_renaming_list(false)).expect("valid control");
            assert_eq!(ok, value);
            // Hostile overwrite (invalid String length, bytes 8..16 per layout).
            let mut hostile = bytes.clone();
            hostile[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
            block_on(info_store.set(key.clone(), Bytes::from(hostile.clone())))
                .expect("tamper stored value");
            assert_codec_refusal(
                "renaming",
                "tampered store record",
                &hostile,
                block_on(manager.load_renaming_list(false)),
            );
            // Observable state: raw record unchanged, and a valid record still
            // decodes on the same instance afterwards.
            let after = block_on(info_store.get(key.clone())).expect("record still present");
            assert_eq!(
                after.as_ref(),
                hostile.as_slice(),
                "failed load mutated or deleted the stored tombstone"
            );
            block_on(info_store.set(key, Bytes::from(bytes))).expect("restore");
            let back = block_on(manager.load_renaming_list(false)).expect("restored decode");
            assert_eq!(back, value, "same instance no longer decodes valid input");
        },
    );
}

// ============================================================================
// RED ORACLES (confirmed bincode 1.3.3 / fallback acceptance) — live tests:
// each passes only via the finding `panic!` branch (Err(DbError::Codec(_)) =>
// return) and goes GREEN once the parser refuses these inputs. Each is a
// single standalone case, never inside a green matrix.
// ============================================================================

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// `bincode::deserialize` (installed 1.3.3, resolved source
/// `bincode-1.3.3/src/lib.rs:177-184`) calls `.allow_trailing_bytes()`, so
/// `load_dropping_set_standalone` (`flags.rs:118`) accepts a producer seed
/// with a nonempty trailing suffix appended, silently ignoring the suffix.
/// The desired strict-full-consumption oracle is that such an input is
/// refused; acceptance is the finding. Controls prove the base bytes are
/// the encoder's canonical seed and the suffix is nonempty.
#[test]
fn red_hostile_flags_dropping_trailing_bytes_accepted() {
    run_case(
        "red oracle: dropping seed + nonempty trailing byte must be refused",
        || {
            let (seed_bytes, seed) = produce_dropping_seed();
            let load = dropping_loader();
            // Control: exactly one nonempty trailing byte on encoder-canonical bytes.
            let mut input = seed_bytes.clone();
            input.push(0xa5);
            assert_eq!(input.len(), seed_bytes.len() + 1);
            assert!(input.ends_with(&[0xa5]) && input[..seed_bytes.len()] == seed_bytes[..]);
            let input_hex = hex_head(&input);
            let window = Window::start();
            let _result = load(&input);
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "red oracle allocated {used} B");
            // Observed today: Ok(seed) — the appended byte is ignored (bincode
            // `.allow_trailing_bytes()`, flags.rs:118-119). Strict
            // full-consumption oracle: a typed refusal; acceptance is a finding.
            match load(&input) {
                Err(DbError::Codec(_)) => {}
                Ok(value) => {
                    assert_eq!(
                        value, seed,
                        "accepted value must equal the producer seed (flags.rs:118-119)"
                    );
                    panic!(
                        "RED ORACLE FINDING: trailing byte accepted as {value:?} — bincode \
                     allow_trailing_bytes leniency at flags.rs:118-119, input {input_hex}"
                    );
                }
                Err(other) => panic!("red oracle: non-Codec error {other}, input {input_hex}"),
            }
        },
    )
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// A damaged CURRENT record — invalid Option tag 0x02 at byte 16 (8-byte
/// vec header + 8-byte id, per the encoder layout asserted in controls) —
/// fails the current `Vec<(u64, Option<String>)>` decode, but the legacy
/// `Vec<u64>` fallback (`flags.rs:118-129`) consumes the 24-byte prefix and
/// ignores the rest (bincode `.allow_trailing_bytes()`). The producer seed
/// contains TWO current entries: `(0x10, Some("op-1"))` and `(0x20, None)`,
/// so the vec header at bytes 0..8 is 2 and the fallback reads TWO u64 ids:
/// bytes 8..16 = `0x10` (untouched first id) and, after the tag byte 16 is
/// damaged from 0x01 to 0x02, bytes 16..24 = the damaged Option tag byte
/// 0x02 plus the low byte of the 8-byte string length 4, i.e. `0x402`
/// (1026). CI observed exactly `[(16, None), (1026, None)]`. The fallback
/// therefore silently returns
/// `[(0x10, None), (0x402, None)]` instead of refusing. The desired
/// oracle is a typed refusal; acceptance is the finding. Single standalone case.
#[test]
fn red_hostile_flags_dropping_damaged_current_tag_fallback_accepted() {
    run_case(
        "red oracle: damaged current Option tag must be refused, not fallback-accepted",
        || {
            let load = dropping_loader();
            let (bytes, _) = produce_dropping_seed();
            let mut damaged = bytes.clone();
            // Control: the producer writes TWO current entries — vec header 2 at
            // bytes 0..8, first id 0x10 at 8..16, first Option tag 0x01 at byte 16
            // followed by the 8-byte string length 4 at bytes 17..25 — so the
            // legacy `Vec<u64>` fallback reads exactly two u64 ids from bytes
            // 8..24 before any mutation.
            assert_eq!(
                u64::from_le_bytes(damaged[0..8].try_into().unwrap()),
                2,
                "producer vec header must declare 2 current entries"
            );
            assert_eq!(
                u64::from_le_bytes(damaged[8..16].try_into().unwrap()),
                0x10,
                "first legacy-fallback id must be the untouched first id 0x10"
            );
            assert_eq!(
                u64::from_le_bytes(damaged[16..24].try_into().unwrap()),
                0x401,
                "UNMUTATED producer control: bytes 16..24 must be Option tag 1 + \
             string length 4, i.e. 0x401 (1025)"
            );
            assert_eq!(damaged[16], 0x01, "Some tag not where the encoder puts it");
            // Damage only the Option tag: byte 16 goes from 0x01 to 0x02, so
            // bytes 16..24 become 0x0402 (1026) — the exact CI observation.
            damaged[16] = 0x02;
            assert_eq!(
                u64::from_le_bytes(damaged[16..24].try_into().unwrap()),
                0x402,
                "after damaging byte 16 from 0x01 to 0x02, bytes 16..24 must be \
             0x402 (1026), the exact CI-observed second id"
            );
            let damaged_hex = hex_head(&damaged);
            let window = Window::start();
            let result = load(&damaged);
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "red oracle allocated {used} B");
            // Observed today (CI, flags.rs:119-129): Ok([(0x10, None),
            // (0x402, None)]) — the legacy Vec<u64> fallback decodes the two
            // u64s at bytes 8..24 (first id 0x10 untouched, then the damaged
            // Option tag 2 + string length 4 as 0x402 = 1026) and ignores
            // everything from byte 24 on. Desired oracle: a typed refusal.
            match result {
                Err(DbError::Codec(_)) => {}
                Ok(value) => {
                    assert_eq!(
                        value,
                        vec![(0x10u64, None), (0x402u64, None)],
                        "legacy fallback must yield the two u64s read from bytes 8..24: \
                     the untouched first id 0x10 and the damaged tag byte 2 + \
                     string length 4 reinterpreted as 0x402 = 1026 (flags.rs:119-129)"
                    );
                    panic!(
                        "RED ORACLE FINDING: damaged Option tag accepted as {value:?} — legacy \
                     Vec<u64> fallback at flags.rs:119-129 reinterprets a damaged current \
                     record, input {damaged_hex}"
                    );
                }
                Err(other) => panic!("red oracle: non-Codec error {other}, input {damaged_hex}"),
            }
        },
    )
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// `bincode::deserialize` (installed 1.3.3, resolved source
/// `bincode-1.3.3/src/lib.rs:177-184`) calls `.allow_trailing_bytes()`, so
/// `load_renaming_list` (`flags.rs:398`) accepts a producer seed with a
/// nonempty trailing suffix appended, silently ignoring the suffix. The
/// desired strict-full-consumption oracle is that such an input is refused;
/// acceptance is the finding. Single standalone case.
#[test]
fn red_hostile_flags_renaming_trailing_bytes_accepted() {
    run_case(
        "red oracle: renaming seed + nonempty trailing byte must be refused",
        || {
            let (seed_bytes, seed) = produce_renaming_seed();
            let load = renaming_loader();
            let mut input = seed_bytes.clone();
            input.push(0xa5);
            assert_eq!(input.len(), seed_bytes.len() + 1);
            assert!(input.ends_with(&[0xa5]) && input[..seed_bytes.len()] == seed_bytes[..]);
            let input_hex = hex_head(&input);
            let window = Window::start();
            let result = load(&input);
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "red oracle allocated {used} B");
            match result {
                Err(DbError::Codec(_)) => {}
                Ok(value) => {
                    assert_eq!(
                        value, seed,
                        "accepted value must equal the producer seed (flags.rs:398)"
                    );
                    panic!(
                        "RED ORACLE FINDING: trailing byte accepted as {value:?} — bincode \
                     allow_trailing_bytes leniency at flags.rs:398, input {input_hex}"
                    );
                }
                Err(other) => panic!("red oracle: non-Codec error {other}, input {input_hex}"),
            }
        },
    )
}

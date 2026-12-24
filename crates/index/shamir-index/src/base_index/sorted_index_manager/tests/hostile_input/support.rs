//! Shared support for the hostile-input tests of the sorted index manager
//! persisted loaders (split from the former monolithic `hostile_input.rs`).
//!
//! Items here are `pub(crate)` and consumed by sibling modules
//! `defs_tests` / `tombstone_tests` via `super::support::*`.
pub(crate) use bytes::Bytes;
pub(crate) use futures::executor::block_on;
pub(crate) use serde::de::DeserializeOwned;
pub(crate) use serde::Serialize;
pub(crate) use shamir_storage::error::{DbError, DbResult};
pub(crate) use shamir_storage::storage_in_memory::InMemoryStore;
pub(crate) use shamir_storage::types::{RecordKey, Store};
pub(crate) use shamir_types::types::record_id::RecordId;
pub(crate) use std::fmt::Debug;
use std::sync::mpsc;
pub(crate) use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::base_index::sorted_index_manager::SortedIndexDefinition;
pub(crate) use crate::base_index::sorted_index_manager::SortedIndexManager;
pub(crate) use crate::durable_family::{self, FAMILY_HEADER_BYTES};
pub(crate) use crate::tests::support::allocation_counter::Window;
pub(crate) use crate::IndexState;

/// Per-loader allocation bounds.
///
/// `inner.rs::load` decodes exactly ONE shape now (the four-tier `bincode`
/// chain is gone), through `crate::durable_family::open`. The pinned bincode's
/// `size_hint::cautious` (serde 1.0.229 `core/private/size_hint.rs:12-21`) caps
/// each collection's cautious reservation at 1 MiB per container, so a crafted
/// hostile input that presents each nested declared count before failing can
/// drive ONE reserve PER `Vec` DESERIALIZED FIELD.
///
/// Exact `Vec` fields of the current `SortedIndexDefinition`
/// (`base_index/meta/sorted_index_definition.rs`): outer
/// `Vec<SortedIndexDefinition>`, `field_path: Vec<u64>`,
/// `included_fields: Vec<Vec<String>>`, and each inner `Vec<String>` — 4
/// reserves. (`included_fields_interned` is `#[serde(skip)]`, so it never
/// reserves.)
///
/// Bound: 4 * 1 MiB, plus a +256 KiB CODE-BASED input/scratch allowance (NOT a
/// measured result — the hostile fixtures are < 100 B and the manager/store
/// scaffolding is bounded). The tombstone loaders (`ddl.rs`) decode a single
/// `Vec<u64>` / `Vec<(u64, u64)>` (regular/unique hash flags are handled
/// separately), so they only ever hit ONE such reserve → 1 MiB plus the same
/// modest margin.
pub(crate) const MAX_DEFS_ALLOC_BYTES: usize = 4 * 1024 * 1024 + 256 * 1024;
pub(crate) const MAX_TOMBSTONE_ALLOC_BYTES: usize = 1024 * 1024 + 256 * 1024;

pub(crate) const WATCHDOG: Duration = Duration::from_secs(30);
pub(crate) const WORKER_STACK: usize = 32 * 1024 * 1024;

/// Replacement bytes for the single-byte mutation matrix.
pub(crate) const MUTANT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Key under which `persist_defs` stores the defs blob (`sorted_indexes`
/// truncated to 12 bytes by `RecordId::system`).
pub(crate) fn defs_key() -> RecordKey {
    RecordId::system("sorted_indexes").to_bytes().into()
}

/// Key used by `save_dropping_sorted`.
pub(crate) fn drop_key() -> RecordKey {
    RecordId::system("sidx_drop").to_bytes().into()
}

/// Key used by `save_renaming_sorted`.
pub(crate) fn ren_key() -> RecordKey {
    RecordId::system("sidx_ren").to_bytes().into()
}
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

pub(crate) fn hex_head(bytes: &[u8]) -> String {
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

/// Runs one case on a watchdog worker thread; a panic or a 30 s expiry fails
/// the test with the case name. A never-awaiting CPU loop cannot be
/// preempted by this.
pub(crate) fn run_case(name: &str, case: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<String>();
    let label = name.to_string();
    thread::Builder::new()
        .name(label.clone())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(case));
            // Include the inner panic payload so the real cause (e.g. an
            // allocation-window assertion) is visible, not just the watchdog
            // wrapper. Test-only; no unsafe, no extra map.
            let _ = tx.send(match result {
                Ok(()) => String::new(),
                Err(payload) => {
                    let inner = if let Some(s) = payload.downcast_ref::<&str>() {
                        (*s).to_string()
                    } else if let Some(s) = payload.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        String::new()
                    };
                    if inner.is_empty() {
                        format!("case {label} panicked")
                    } else {
                        format!("case {label} panicked: {inner}")
                    }
                }
            });
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(msg) if msg.is_empty() => {}
        Ok(msg) => panic!("{msg}"),
        Err(_) => panic!("case {name} did not terminate within {WATCHDOG:?}"),
    }
}

/// LEB128 varint, postcard's length encoding. Test-only: it builds hostile
/// declared lengths, never an expected payload.
pub(crate) fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// Rewrites the payload's declared collection count — the first payload byte
/// (`FAMILY_HEADER_BYTES` into the framed record, a varint). Every caller
/// asserts the producer's own count byte first, so the hostile varint simply
/// replaces that byte.
pub(crate) fn set_declared_count(input: &[u8], value: u64) -> Vec<u8> {
    let mut m = input[..FAMILY_HEADER_BYTES].to_vec();
    m.extend_from_slice(&varint(value));
    m.extend_from_slice(&input[FAMILY_HEADER_BYTES + 1..]);
    m
}

/// A loader under test: raw stored bytes -> decoded list. `load` is
/// exercised through `SortedIndexManager::new` (its only entry point).
pub(crate) type Loader<T> = Arc<dyn Fn(&[u8]) -> DbResult<Vec<T>> + Send + Sync>;

/// Real store+manager path for `inner.rs::load`: the bytes are written
/// under `system:sorted_indexes` exactly as `persist_defs` does, then a
/// fresh manager decodes them at construction.
pub(crate) fn defs_loader() -> Loader<SortedIndexDefinition> {
    Arc::new(|bytes: &[u8]| {
        let store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
        block_on(store.set(defs_key(), Bytes::copy_from_slice(bytes)))
            .expect("seed defs store set");
        block_on(SortedIndexManager::new(Arc::clone(&store))).map(|m| m.iter_indexes())
    })
}

/// Real store+manager path for `load_dropping_sorted`: the bytes are
/// written under `system:sidx_drop` into a live manager's info-store.
pub(crate) fn drop_loader() -> Loader<u64> {
    Arc::new(|bytes: &[u8]| {
        let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
        let manager =
            block_on(SortedIndexManager::new(Arc::clone(&info_store))).expect("fresh manager");
        block_on(info_store.set(drop_key(), Bytes::copy_from_slice(bytes)))
            .expect("seed store set");
        block_on(manager.load_dropping_sorted())
    })
}

/// Real store+manager path for `load_renaming_sorted`: the bytes are
/// written under `system:sidx_ren` into a live manager's info-store.
pub(crate) fn ren_loader() -> Loader<(u64, u64)> {
    Arc::new(|bytes: &[u8]| {
        let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
        let manager =
            block_on(SortedIndexManager::new(Arc::clone(&info_store))).expect("fresh manager");
        block_on(info_store.set(ren_key(), Bytes::copy_from_slice(bytes))).expect("seed store set");
        block_on(manager.load_renaming_sorted())
    })
}

/// Producer seed for the defs blob: `register` (persist_defs) persists a
/// COVERING definition with `state = Building` and a nonzero
/// `ready_at_version`, then the raw bytes are read back from the store.
pub(crate) fn produce_defs_seed() -> (Vec<u8>, Vec<SortedIndexDefinition>) {
    let store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let manager = block_on(SortedIndexManager::new(Arc::clone(&store))).expect("fresh manager");
    let mut def =
        SortedIndexDefinition::with_included(0x10, vec![0x20], vec![vec!["a".to_string()]]);
    def.ready_at_version = 7;
    def.state = IndexState::Building;
    block_on(manager.register(def)).expect("register seed def");
    let bytes = block_on(store.get(defs_key())).expect("seed bytes present");
    (bytes.to_vec(), manager.iter_indexes())
}

/// Producer seed for `sidx_drop` via `add_to_dropping_sorted`.
pub(crate) fn produce_drop_seed() -> (Vec<u8>, Vec<u64>) {
    let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let manager =
        block_on(SortedIndexManager::new(Arc::clone(&info_store))).expect("fresh manager");
    block_on(manager.add_to_dropping_sorted(0x10)).expect("add_to_dropping");
    let bytes = block_on(info_store.get(drop_key())).expect("seed bytes present");
    let value = block_on(manager.load_dropping_sorted()).expect("seed decode");
    (bytes.to_vec(), value)
}

/// Producer seed for `sidx_ren` via `add_to_renaming_sorted`.
pub(crate) fn produce_ren_seed() -> (Vec<u8>, Vec<(u64, u64)>) {
    let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let manager =
        block_on(SortedIndexManager::new(Arc::clone(&info_store))).expect("fresh manager");
    block_on(manager.add_to_renaming_sorted(0x11, 0x22)).expect("add_to_renaming");
    let bytes = block_on(info_store.get(ren_key())).expect("seed bytes present");
    let value = block_on(manager.load_renaming_sorted()).expect("seed decode");
    (bytes.to_vec(), value)
}

/// One hostile case: valid control on the SAME loader, then the hostile
/// input under the allocation window. Outcome must be a typed
/// `DbError::Codec` refusal or an accepted value that DIFFERS from the
/// seed after a real byte change (a decode equal to the seed means an
/// ignored byte — a finding) and is stable under re-encode + re-decode.
pub(crate) fn run_single_case<T>(
    name: String,
    load: Loader<T>,
    family: u8,
    seeded: (Vec<u8>, Vec<T>),
    hostile: Vec<u8>,
    at: (usize, u8),
    max_alloc_bytes: usize,
) where
    T: DeserializeOwned + Serialize + Clone + Debug + PartialEq + Send + 'static,
{
    let (seed_bytes, seed) = seeded;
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
            used <= max_alloc_bytes,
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
                assert_ne!(
                    v,
                    seed,
                    "case {label}: decode equals seed after real byte change \
                     (offset {offset}, byte {byte:#04x}) — byte ignored, input {}",
                    hex_head(&hostile)
                );
                let re = durable_family::seal(family, &v).expect("re-encode accepted value");
                let v2 = load(&re).expect("case {label}: re-encode of accepted value refused");
                assert_eq!(
                    v2,
                    v,
                    "case {label}: unstable decode (offset {offset}, byte {byte:#04x}), \
                     input {}",
                    hex_head(&hostile)
                );
            }
        }
    });
}

/// Every proper prefix of a producer seed: typed Codec refusal OR a stable
/// accepted value that differs from the seed (strict single-shape loaders
/// never accept a truncated decode; the legacy fallback tiers legitimately
/// accept prefixes fully containing an older tier's shape).
pub(crate) fn run_prefix_cases<T>(
    label: &str,
    load: &Loader<T>,
    family: u8,
    seed_bytes: &[u8],
    seed: Vec<T>,
    max_alloc_bytes: usize,
) where
    T: DeserializeOwned + Serialize + Clone + Debug + PartialEq + Send + 'static,
{
    for len in 1..seed_bytes.len() {
        run_single_case(
            format!("{label} prefix len {len}"),
            Arc::clone(load),
            family,
            (seed_bytes.to_vec(), seed.clone()),
            seed_bytes[..len].to_vec(),
            (len, 0),
            max_alloc_bytes,
        );
    }
}

/// Single-byte replacement matrix over a producer seed (skips no-change
/// mutations).
pub(crate) fn run_mutation_matrix<T>(
    label: &str,
    load: &Loader<T>,
    family: u8,
    seed: &[T],
    seed_bytes: &[u8],
    stride: usize,
    max_alloc_bytes: usize,
) where
    T: DeserializeOwned + Serialize + Clone + Debug + PartialEq + Send + 'static,
{
    for offset in (0..seed_bytes.len()).step_by(stride) {
        for byte in MUTANT_BYTES {
            if seed_bytes[offset] == byte {
                continue;
            }
            let mut mutated = seed_bytes.to_vec();
            mutated[offset] = byte;
            run_single_case(
                format!("{label} offset {offset} byte {byte:#04x}"),
                Arc::clone(load),
                family,
                (seed_bytes.to_vec(), seed.to_vec()),
                mutated,
                (offset, byte),
                max_alloc_bytes,
            );
        }
    }
}

pub(crate) fn assert_codec_refusal<T: Debug>(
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

pub(crate) fn assert_random_and_bomb<T>(
    label: &str,
    load: &Loader<T>,
    family: u8,
    payload_len: usize,
) where
    T: DeserializeOwned + Serialize + Debug + PartialEq + 'static,
{
    for rng_seed in [0xdead_beefu64, 0x0f1e_2d3c, 0x1234_abcd] {
        let mut rng = Xorshift::new(rng_seed);
        let payload: Vec<u8> = (0..payload_len).map(|_| rng.byte()).collect();
        match load(&payload) {
            Err(DbError::Codec(_)) => {}
            Err(e) => panic!("{label} rng seed {rng_seed:#x}: non-Codec error {e}"),
            Ok(v) => {
                let re = durable_family::seal(family, &v).expect("re-encode");
                let again = load(&re).expect("re-decode accepted value");
                assert_eq!(again, v, "{label} rng seed {rng_seed:#x} unstable");
            }
        }
    }
    // Nesting bomb: 10_000 repeated u64::MAX declared-length fields
    // (bincode vec decode is iterative — must refuse, not hang).
    let mut bomb = Vec::new();
    for _ in 0..10_000 {
        bomb.extend_from_slice(&u64::MAX.to_le_bytes());
    }
    assert_codec_refusal(label, "nesting bomb", &bomb, load(&bomb));
}
/// Accepted-seed control: decode equals the producer value under the
/// allocation window, and re-encoding the decoded value reproduces the
/// exact producer bytes (canonical encoder; instance_epoch is
/// `#[serde(skip)]`).
pub(crate) fn assert_seed_roundtrip<T>(
    label: &str,
    load: &Loader<T>,
    family: u8,
    bytes: &[u8],
    seed: &[T],
    max_alloc_bytes: usize,
) where
    T: DeserializeOwned + Serialize + Debug + PartialEq + 'static,
{
    let window = Window::start();
    let decoded = load(bytes).expect("seed decode");
    let used = window.finish();
    assert!(
        used <= max_alloc_bytes,
        "{label} seed decode allocated {used} B"
    );
    assert_eq!(decoded, seed, "{label} decode(encode(x)) != x");
    assert_eq!(
        durable_family::seal(family, &decoded).expect("re-encode"),
        bytes,
        "{label} encoder not canonical"
    );
}

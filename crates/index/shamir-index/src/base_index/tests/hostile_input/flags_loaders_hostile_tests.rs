//! Hostile-input tests for `IndexManager` tombstone-list loaders (task
//! #2171, group B): `load_dropping_set_standalone` and `load_renaming_list`
//! (`src/base_index/index_manager/flags.rs`). Both read values back from the
//! info-store on reopen, so every stored byte is adversary-chosen.
//!
//! Seeds come ONLY from the crate's own producers: `add_to_dropping` /
//! `add_to_renaming` (which persist via `save_dropping_*` /
//! `save_renaming_*`), read back as raw store bytes. Old-format fixtures are
//! built from those same producer bytes with the family frame removed, because
//! the missing frame is exactly what the loader must refuse now.
//!
//! Format (see `crate::durable_family`):
//! `[magic "SDBI":4][family:1][version:1][postcard]`, postcard payload =
//! varint count, then one entry per tombstone (varint `u64` id, then for the
//! hash-drop family an `Option` tag byte + varint-length string).
//!
//! Oracles:
//!
//! 1. a producer seed plus a nonempty trailing suffix: refused;
//! 2. every proper prefix: refused (one format, one decoder — no legacy tier
//!    may reinterpret a truncated record);
//! 3. a `bincode`-era record (the retired `Vec<u64>` shape or the retired bare
//!    `Vec<(u64, Option<String>)>` / `Vec<HashRenameTombstone>` shape):
//!    refused by name ("unsupported old format");
//! 4. a damaged current record (invalid `Option` tag, inflated declared string
//!    length, inflated declared count): refused.
//!
//! Trailing-byte strict refusals are asserted as ordinary tests at the bottom of
//! this file. Allocation bound: one collection reservation per decode is capped
//! at 1 MiB by serde's cautious size hint (serde 1.0.229
//! `core/private/size_hint.rs:12-21`), and the legacy fallback that used to make
//! TWO reservations is gone — see `MAX_ALLOC_BYTES`.
//!
//! Watchdog: each case runs on its own worker thread with a 32 MiB stack
//! and a 30 s join timeout. A CPU loop that never awaits CANNOT be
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
use crate::durable_family::{self, FAMILY_HASH_DROP, FAMILY_HASH_RENAME, FAMILY_HEADER_BYTES};
use crate::tests::support::allocation_counter::Window;

/// Derived allocation cap (serde 1.0.229, `core/private/size_hint.rs:12-21`):
/// each hinted collection reservation is capped at 1 MiB. Both loaders decode
/// exactly ONE collection now (the `bincode`-era legacy `Vec<u64>` fallback that
/// made a second reservation is gone), so the worst case is one 1 MiB outer
/// `Vec` reservation plus the per-entry `String` payloads, which are bounded by
/// the input itself. The fixed +256 KiB margin is code-derived (largest element
/// `size_of::<(u64, Option<String>)>()` = 32 B, nested `String` payloads, decode
/// scratch). `u64::MAX` declared lengths are refused, never reserved: the
/// inflated-length tests below prove the decode fails without allocating
/// anywhere near `u64::MAX` bytes.
const MAX_ALLOC_BYTES: usize = 1024 * 1024 + 256 * 1024;

const WATCHDOG: Duration = Duration::from_secs(30);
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

/// Runs one case on a watchdog worker thread; a panic or a 30 s expiry fails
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

/// LEB128 varint, postcard's length encoding. Test-only: it builds hostile
/// declared lengths, never an expected payload.
fn varint(mut value: u64) -> Vec<u8> {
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

/// The producer's own payload with the family frame removed: no magic, no
/// family tag, no version — the shape every pre-migration record had. The
/// payload is the real encoder's, so a case built on it pins the FRAME
/// dispatch rather than a retired payload codec.
fn unframed_legacy(framed: &[u8]) -> Vec<u8> {
    framed[FAMILY_HEADER_BYTES..].to_vec()
}

/// Rewrites the payload's declared collection count — the first payload byte
/// (`FAMILY_HEADER_BYTES` into the framed record, a varint) — of a producer
/// seed. The seed's own count is one byte wide (`assert_eq!` in every caller
/// checks that against the producer bytes first), so the hostile varint simply
/// replaces that byte.
fn rewrite_declared_count(seed: &[u8], new_len: u64) -> Vec<u8> {
    let mut m = seed[..FAMILY_HEADER_BYTES].to_vec();
    m.extend_from_slice(&varint(new_len));
    m.extend_from_slice(&seed[FAMILY_HEADER_BYTES + 1..]);
    m
}

/// One hostile case: valid control on the SAME loader instance, then the
/// hostile input under the allocation window. Outcome must be a typed
/// `DbError::Codec` refusal or a stable accepted value
/// (`decode(encode(x)) == x`); when `refuse_or_differ` a decode equal to
/// the seed after a real byte change is an ignored-byte finding. The
/// accepted-value oracle deliberately does NOT require the re-encoded
/// bytes to equal the mutated input: a mutated byte can encode a different,
/// equally valid value, so the stable oracle is `decode(encode(v)) == v`.
fn run_single_case<T>(
    name: String,
    load: Loader<T>,
    family: u8,
    seeded: (Vec<u8>, Vec<T>),
    hostile: Vec<u8>,
    at: (usize, u8),
    refuse_or_differ: bool,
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
                let re = durable_family::seal(family, &v).expect("re-encode accepted value");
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

/// Every proper prefix (a truncated framed record), with allocation window and
/// typed-refusal assertion.
fn run_prefix_cases<T>(label: &str, load: &Loader<T>, _family: u8, seed_bytes: &[u8])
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
    family: u8,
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
                family,
                (seed_bytes.to_vec(), seed.to_vec()),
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
            durable_family::seal(FAMILY_HASH_DROP, &decoded).expect("re-encode"),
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
fn hostile_flags_dropping_proper_prefixes_refuse() {
    run_case("dropping every proper prefix is a Codec refusal", || {
        let (bytes, _) = produce_dropping_seed();
        let load = dropping_loader();
        let total = bytes.len();
        // Frame controls: the magic, the family tag and the format version
        // are where `crate::durable_family` puts them, and the payload's
        // declared count is the producer's real entry count.
        assert_eq!(
            bytes[..FAMILY_HEADER_BYTES - 2],
            b"SDBI"[..],
            "producer does not start with the family magic; input {}",
            hex_head(&bytes)
        );
        assert_eq!(bytes[FAMILY_HEADER_BYTES - 2], FAMILY_HASH_DROP);
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES],
            2,
            "producer declares two entries; input {}",
            hex_head(&bytes)
        );
        for len in 1..total {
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
    });
}
#[test]
fn hostile_flags_dropping_single_byte_replacements() {
    run_case("dropping single-byte replacement matrix", || {
        let (bytes, value) = produce_dropping_seed();
        let load = dropping_loader();
        // Small seed: full stride (no stride cap needed below 512 B).
        run_mutation_matrix(
            "dropping replacement",
            &load,
            FAMILY_HASH_DROP,
            &value,
            &bytes,
            1,
        );
    });
}

#[test]
fn hostile_flags_dropping_inflated_declared_lengths() {
    run_case(
        "dropping inflated declared lengths are typed refusals",
        || {
            let (bytes, _) = produce_dropping_seed();
            let load = dropping_loader();
            // The declared entry count is the first payload byte (control
            // asserted, so the rewrite lands where the encoder puts it). Any
            // count the input cannot supply is refused, and none reserves
            // anywhere near the declared bytes (serde 1.0.229 caps hinted
            // reservations at 1 MiB per collection).
            assert_eq!(
                bytes[FAMILY_HEADER_BYTES],
                2,
                "producer declares two entries; input {}",
                hex_head(&bytes)
            );
            for len in [3u64, u32::MAX as u64, u64::MAX] {
                let mutated = rewrite_declared_count(&bytes, len);
                assert_codec_refusal(
                    "dropping",
                    &format!("declared vec len {len}"),
                    &mutated,
                    load(&mutated),
                );
            }
            // A pre-migration list (no family frame) is refused outright — its
            // declared count is never trusted, because the record itself is
            // unsupported.
            let legacy = unframed_legacy(&bytes);
            assert_codec_refusal("dropping legacy", "unframed record", &legacy, load(&legacy));
            // Inflated op_id String length INSIDE the first entry: the string
            // length varint sits two bytes after the count (entry id, then the
            // `Some` tag), asserted against the producer bytes first.
            let string_len_at = FAMILY_HEADER_BYTES + 3;
            assert_eq!(
                bytes[string_len_at],
                4,
                "op_id length varint not where the encoder puts it; input {}",
                hex_head(&bytes)
            );
            let mut mutated = bytes.clone();
            mutated[string_len_at] = 0x7f;
            assert_codec_refusal(
                "dropping",
                "declared op_id len 127",
                &mutated,
                load(&mutated),
            );
        },
    );
}

/// Both pre-migration shapes of this key — the retired pre-#1051 id-only list
/// and the retired bare `(id, op_id)` pair list — are UNSUPPORTED OLD FORMATS:
/// each is refused with a typed error naming the old format (design §3.1),
/// never reinterpreted as `(id, None)` entries.
///
/// Each fixture is the producer's own payload with the family frame removed:
/// the frame is what dispatch keys on, and its absence is the one fact every
/// real old file carries.
#[test]
fn hostile_flags_dropping_old_bincode_shapes_refused() {
    run_case("dropping old bincode shapes are refused", || {
        let load = dropping_loader();
        let (framed, _) = produce_dropping_seed();
        let legacy_pairs = unframed_legacy(&framed);
        // The pre-#1051 record carried no op_id at all, so it was one field
        // shorter than today's pairs; a payload missing its trailing byte
        // stands in for that shorter shape.
        let legacy_without_op_id = legacy_pairs[..legacy_pairs.len() - 1].to_vec();
        for (label, fixture) in [
            ("retired id-only list", legacy_without_op_id),
            ("retired bare pair list", legacy_pairs),
        ] {
            match load(&fixture) {
                Err(DbError::Codec(message)) => assert!(
                    message.contains("unsupported old format"),
                    "{label}: refusal must name the old format, got {message}"
                ),
                Err(e) => panic!("{label}: non-Codec error {e}"),
                Ok(v) => panic!(
                    "{label}: old-format bytes accepted as {v:?}, input {}",
                    hex_head(&fixture)
                ),
            }
        }
        // Damage control used by the dedicated damaged-tag test: the first
        // entry's `Some` tag sits after the count and the id varint.
        let (bytes, _) = produce_dropping_seed();
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES + 2],
            0x01,
            "Some tag not where the encoder puts it; input {}",
            hex_head(&bytes)
        );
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
                    let re = durable_family::seal(FAMILY_HASH_DROP, &v).expect("re-encode");
                    let again = load(&re).expect("re-decode accepted value");
                    assert_eq!(again, v, "rng seed {rng_seed:#x} unstable");
                }
            }
        }
        // Nesting beyond any documented bound built by repetition: 10_000
        // back-to-back u64::MAX declared-length fields. The first four bytes are
        // not the family magic, so this is refused as an old/foreign record —
        // the decoder never walks a declared length.)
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
            // Hostile overwrite: the magic is destroyed, so the record is
            // refused as an old/foreign format — a guaranteed refusal that does
            // not depend on any payload detail.
            let mut hostile = bytes.clone();
            hostile[0..4].copy_from_slice(b"BDDR");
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
            durable_family::seal(FAMILY_HASH_RENAME, &decoded).expect("re-encode"),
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
        run_prefix_cases("renaming", &load, FAMILY_HASH_RENAME, &bytes);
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
        run_mutation_matrix(
            "renaming replacement",
            &load,
            FAMILY_HASH_RENAME,
            &value,
            &bytes,
            2,
        );
    });
}

#[test]
fn hostile_flags_renaming_inflated_lengths_and_random() {
    run_case("renaming inflated lengths, random payloads", || {
        let (bytes, _) = produce_renaming_seed();
        let load = renaming_loader();
        // The declared entry count is the first payload byte; a count the input
        // cannot supply is a typed refusal.
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES],
            1,
            "producer declares one entry; input {}",
            hex_head(&bytes)
        );
        for len in [2u64, u32::MAX as u64, u64::MAX] {
            let mutated = rewrite_declared_count(&bytes, len);
            assert_codec_refusal(
                "renaming",
                &format!("declared vec len {len}"),
                &mutated,
                load(&mutated),
            );
        }
        // Inflated String length of the first field (old_name): its length
        // varint is the payload byte right after the count — asserted against
        // the producer bytes before rewriting.
        let old_name_len_at = FAMILY_HEADER_BYTES + 1;
        assert_eq!(
            bytes[old_name_len_at],
            7,
            "old_idx length varint not where the encoder puts it; input {}",
            hex_head(&bytes)
        );
        let mut mutated = bytes.clone();
        mutated[old_name_len_at] = 0x7f;
        assert_codec_refusal(
            "renaming",
            "declared old_name len 127",
            &mutated,
            load(&mutated),
        );
        // Trailing bytes are asserted in the strict ordinary test
        // `hostile_flags_renaming_trailing_bytes_refused`. Pseudo-random
        // payloads: typed refusal or stable accepted value.
        for rng_seed in [0xdead_beefu64, 0x0f1e_2d3c, 0x1234_abcd] {
            let mut rng = Xorshift::new(rng_seed);
            let payload: Vec<u8> = (0..128).map(|_| rng.byte()).collect();
            match load(&payload) {
                Err(DbError::Codec(_)) => {}
                Err(e) => panic!("rng seed {rng_seed:#x}: non-Codec error {e}"),
                Ok(v) => {
                    let re = durable_family::seal(FAMILY_HASH_RENAME, &v).expect("re-encode");
                    let again = load(&re).expect("re-decode accepted value");
                    assert_eq!(again, v, "rng seed {rng_seed:#x} unstable");
                }
            }
        }
        // Nesting bomb: 10_000 repeated u64::MAX declared-length fields. The
        // first four bytes are not the family magic, so this is refused as an
        // old/foreign record without walking any declared length.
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
            // Hostile overwrite: the first field's length varint (payload byte
            // after the count) inflates past the bytes the input can supply.
            let mut hostile = bytes.clone();
            hostile[FAMILY_HEADER_BYTES + 1] = 0x7f;
            assert_eq!(
                bytes[FAMILY_HEADER_BYTES + 1],
                7,
                "old_idx length varint not where the encoder puts it; input {}",
                hex_head(&bytes)
            );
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
// Strict trailing-byte and damaged-record refusals
// ============================================================================

/// The decoder consumes exactly one framed value, so
/// `load_dropping_set_standalone` refuses a producer seed with a nonempty
/// trailing suffix appended. Controls prove the base bytes are the
/// encoder's canonical seed and the suffix is nonempty.
#[test]
fn hostile_flags_dropping_trailing_bytes_refused() {
    run_case(
        "dropping seed + nonempty trailing byte must be refused",
        || {
            let (seed_bytes, _seed) = produce_dropping_seed();
            let load = dropping_loader();
            let mut input = seed_bytes.clone();
            input.push(0xa5);
            assert_eq!(input.len(), seed_bytes.len() + 1);
            assert!(input.ends_with(&[0xa5]) && input[..seed_bytes.len()] == seed_bytes[..]);
            let input_hex = hex_head(&input);
            let window = Window::start();
            let result = load(&input);
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "trailing byte allocated {used} B");
            assert!(
                matches!(result, Err(DbError::Codec(_))),
                "trailing byte must be refused with DbError::Codec, input {input_hex}"
            );
        },
    )
}

/// A damaged CURRENT record — the first entry's `Option` tag (the payload byte
/// after the declared count and the id varint) replaced by `0x02`, an invalid
/// `Option` discriminant — must be refused, and must not be rescued by any
/// legacy reinterpretation (there is none). The producer seed contains TWO
/// entries: `(0x10, Some("op-1"))` and `(0x20, None)`, so the payload is
/// `[count:2][id:0x10][tag:0x01][len:4]"op-1"[id:0x20][tag:0x00]`. The control
/// assertions prove the mutation lands exactly where the encoder puts the tag.
#[test]
fn hostile_flags_dropping_damaged_current_tag_refused() {
    run_case("damaged current Option tag must be refused", || {
        let load = dropping_loader();
        let (bytes, _) = produce_dropping_seed();
        let mut damaged = bytes.clone();
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES],
            2,
            "producer must declare two entries; input {}",
            hex_head(&bytes)
        );
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES + 1],
            0x10,
            "first entry id must be 0x10; input {}",
            hex_head(&bytes)
        );
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES + 2],
            0x01,
            "Some tag not where the encoder puts it; input {}",
            hex_head(&bytes)
        );
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES + 3],
            4,
            "op_id length varint not where the encoder puts it; input {}",
            hex_head(&bytes)
        );
        // Damage only the Option tag.
        damaged[FAMILY_HEADER_BYTES + 2] = 0x02;
        let damaged_hex = hex_head(&damaged);
        let window = Window::start();
        let result = load(&damaged);
        let used = window.finish();
        assert!(used <= MAX_ALLOC_BYTES, "damaged tag allocated {used} B");
        assert!(
            matches!(result, Err(DbError::Codec(_))),
            "damaged current Option tag must be refused with DbError::Codec, \
                 input {damaged_hex}"
        );
        // The undamaged seed still decodes on the same loader.
        let ok = load(&bytes).expect("undamaged seed decodes");
        assert_eq!(ok.len(), 2, "undamaged seed keeps both entries");
    })
}

/// The longest proper prefix that still contains the whole payload has already
/// been covered above; this test pins the specific truncation that USED to be
/// ambiguous — a prefix ending mid-entry. With the framing in place there is no
/// second interpretation to fall back to, so it is a typed refusal.
#[test]
fn truncated_tombstone_prefix_is_refused() {
    run_case("truncated tombstone prefix is refused", || {
        let load = dropping_loader();
        let (bytes, _) = produce_dropping_seed();
        // Everything but the last payload byte.
        let truncated = bytes[..bytes.len() - 1].to_vec();
        match load(&truncated) {
            Err(DbError::Codec(_)) => {}
            Err(e) => panic!("non-Codec error {e}, input {}", hex_head(&truncated)),
            Ok(v) => panic!(
                "truncated prefix accepted as {v:?}, input {}",
                hex_head(&truncated)
            ),
        }
    });
}

/// The current decoder consumes exactly one framed value, so
/// `load_renaming_list` refuses a producer seed with a nonempty trailing suffix
/// appended.
#[test]
fn hostile_flags_renaming_trailing_bytes_refused() {
    run_case(
        "renaming seed + nonempty trailing byte must be refused",
        || {
            let (seed_bytes, _seed) = produce_renaming_seed();
            let load = renaming_loader();
            let mut input = seed_bytes.clone();
            input.push(0xa5);
            assert_eq!(input.len(), seed_bytes.len() + 1);
            assert!(input.ends_with(&[0xa5]) && input[..seed_bytes.len()] == seed_bytes[..]);
            let input_hex = hex_head(&input);
            let window = Window::start();
            let result = load(&input);
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "trailing byte allocated {used} B");
            assert!(
                matches!(result, Err(DbError::Codec(_))),
                "trailing byte must be refused with DbError::Codec, input {input_hex}"
            );
        },
    )
}

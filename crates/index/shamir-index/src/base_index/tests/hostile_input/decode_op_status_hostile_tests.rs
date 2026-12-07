//! Hostile-input tests for `decode_op_status` (task #2171, group A).
//!
//! The stored bytes are read back from the info-store on reopen, i.e. from
//! a data directory a damaged or malicious producer controls: every byte is
//! adversary-chosen. Seeds come ONLY from the crate's own producer
//! `encode_disk_status` (`[VERSION_BYTE | bincode(DiskDdlOpStatus)]`).
//!
//! Oracles: a typed `DbError::Codec` refusal or a documented `Ok`; every
//! case terminates; never panics. NOTE (observed leniency): the installed
//! bincode 1.3.3 `deserialize` config calls `.allow_trailing_bytes()`, so a
//! seed plus a nonempty trailing suffix is ACCEPTED by `decode_op_status`
//! (`ddl_op_log.rs:141`); this suite does not claim bincode rejects
//! trailing bytes. One intentionally red test documents this.
//! Allocation bound derivation: bincode's
//! slice reader is bounded by the input buffer itself
//! (`bincode::deserialize(&bytes[1..])`, `ddl_op_log.rs`), and a decoded
//! record is at most the seed record (~80 B), so a decode window over an
//! input of at most 128 B cannot legitimately request more than 4 KiB —
//! that constant below is derived from this, not guessed. The counting
//! allocator (`src/tests/support/allocation_counter.rs`, the crate's single
//! `#[global_allocator]` — never a second one here) counts requested bytes
//! on the measuring thread only.
//!
//! Watchdog: each case runs on its own worker thread with a 32 MiB stack
//! and a 2 s join timeout; a CPU loop that never awaits cannot be
//! preempted by it, so an expiry is reported as the failing case name.

use bytes::Bytes;
use futures::executor::block_on;
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_types::types::record_id::RecordId;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::base_index::infra::ddl_op_log::{
    decode_op_status, encode_disk_status, op_status_key, write_op_status_with_cap,
};
use crate::tests::support::allocation_counter::Window;

/// Derived bound: input <= 128 B + one decoded record ~100 B + small
/// scratch — bincode's slice reader cannot reserve past the buffer, so any
/// window above 4 KiB means the parser allocated on a declared length.
const MAX_ALLOC_BYTES: usize = 4096;

const WATCHDOG: Duration = Duration::from_secs(2);
const WORKER_STACK: usize = 32 * 1024 * 1024;

/// Replacement bytes for the single-byte mutation matrix.
const MUTANT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Test-only xorshift64 PRNG with fixed seeds (no OS entropy, reproducible).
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

fn seed_op_id() -> RecordId {
    RecordId::try_from_bytes(&(0x01u8..=0x10).collect::<Vec<u8>>()).expect("16-byte op_id")
}

/// Seed status #1: terminal state (the persisted-population majority).
fn seed_succeeded() -> DdlOpStatus {
    DdlOpStatus {
        op_id: seed_op_id(),
        kind: DdlOpKind::Other {
            description: "x".to_string(),
        },
        state: DdlOpState::Succeeded {
            completed_at: 1_700_000_000_000,
        },
    }
}

/// Seed status #2: non-terminal state.
fn seed_in_progress() -> DdlOpStatus {
    DdlOpStatus {
        op_id: seed_op_id(),
        kind: DdlOpKind::CreateHashIndex {
            index_name: "idx".to_string(),
            table_name: "t".to_string(),
        },
        state: DdlOpState::InProgress,
    }
}

fn disk_bytes(status: &DdlOpStatus) -> Vec<u8> {
    encode_disk_status(status).expect("encode_disk_status")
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
/// the test with the case name (and input hex where the caller includes it
/// in the name). A never-awaiting CPU loop cannot be preempted by this.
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

/// Outcome oracle for a mutated non-empty input: a typed `DbError::Codec`
/// refusal, or a decoded value that DIFFERS from the seed (a checksum-free
/// bincode value may accept a mutated byte as a different VALID value —
/// equality after a real byte change would mean an ignored byte). Also
/// asserts the allocation window stays under the derived cap.
fn assert_refusal_or_differs(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    seed: &DdlOpStatus,
) {
    let bytes = Bytes::copy_from_slice(input);
    let window = Window::start();
    let result = decode_op_status(&bytes);
    let used = window.finish();
    assert!(
        used <= MAX_ALLOC_BYTES,
        "case {name}: allocated {used} B (offset {offset}, byte {byte:#04x}), input {}",
        hex_head(input)
    );
    match result {
        Err(DbError::Codec(_)) => {}
        Err(e) => panic!("case {name}: non-Codec error {e} at offset {offset}, byte {byte:#04x}"),
        Ok(None) => panic!(
            "case {name}: empty decode on non-empty input at offset {offset}, byte {byte:#04x}, \
             input {}",
            hex_head(input)
        ),
        Ok(Some(v)) => {
            assert_ne!(
                v,
                *seed,
                "case {name}: decode equals seed after real byte change (offset {offset}, \
                 byte {byte:#04x}) — byte ignored, input {}",
                hex_head(input)
            );
            // Accepted mutation: the input may be non-canonical (bincode
            // allow_trailing_bytes ignores suffixes after the decoded
            // shape), so the stable oracle is decoded-value stability:
            // decode(encode(v)) == v — never byte equality with the
            // hostile input.
            let re = disk_bytes(&v);
            let re_decoded = decode_op_status(&Bytes::from(re))
                .expect("case {name}: re-encode must decode cleanly")
                .expect("case {name}: re-encode must be non-empty");
            assert_eq!(
                re_decoded,
                v,
                "case {name}: decode(encode(v)) != v (offset {offset}, \
                 byte {byte:#04x}), input {}",
                hex_head(input)
            );
        }
    }
}

fn run_mutation_matrix(name_prefix: &str, seed: &DdlOpStatus, stride: usize) {
    let original = disk_bytes(seed);
    for offset in (0..original.len()).step_by(stride) {
        for byte in MUTANT_BYTES {
            if original[offset] == byte {
                continue;
            }
            let mut mutated = original.clone();
            mutated[offset] = byte;
            let name = format!("{name_prefix} offset {offset} byte {byte:#04x}");
            let seed_clone = seed.clone();
            let input = mutated;
            let case_name = name.clone();
            run_case(&case_name, move || {
                assert_refusal_or_differs(&name, offset, byte, &input, &seed_clone);
            });
        }
    }
}

#[test]
fn hostile_ddl_op_status_accepted_seed_roundtrip() {
    run_case("accepted-seed control roundtrip", || {
        for seed in [seed_succeeded(), seed_in_progress()] {
            let bytes = disk_bytes(&seed);
            let window = Window::start();
            let decoded = decode_op_status(&Bytes::from(bytes.clone()))
                .expect("seed decode")
                .expect("record present");
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "seed decode allocated {used} B");
            assert_eq!(decoded, seed, "decode(encode(x)) != x");
            assert_eq!(disk_bytes(&decoded), bytes, "encoder not canonical");
        }
    });
}

#[test]
fn hostile_ddl_op_status_empty_and_short_prefixes() {
    run_case("empty input decodes to None", || {
        let result = decode_op_status(&Bytes::new()).expect("empty input");
        assert!(result.is_none(), "empty input must decode to Ok(None)");
    });
    run_case("every proper prefix is a typed Codec refusal", || {
        let original = disk_bytes(&seed_succeeded());
        for len in 1..original.len() {
            let prefix = &original[..len];
            let window = Window::start();
            let result = decode_op_status(&Bytes::copy_from_slice(prefix));
            let used = window.finish();
            assert!(
                used <= MAX_ALLOC_BYTES,
                "prefix len {len} allocated {used} B"
            );
            match result {
                Err(DbError::Codec(_)) => {}
                Err(e) => panic!("prefix len {len}: non-Codec error {e}"),
                Ok(v) => panic!(
                    "prefix len {len} of {} accepted as {:?} — input {}",
                    original.len(),
                    v,
                    hex_head(prefix)
                ),
            }
        }
    });
}

#[test]
fn hostile_ddl_op_status_wrong_version_bytes() {
    run_case("wrong version byte is a typed Codec refusal", || {
        let original = disk_bytes(&seed_succeeded());
        for byte in [0x00u8, 0x02, 0x7f, 0x80, 0xff] {
            let mut mutated = original.clone();
            mutated[0] = byte;
            let window = Window::start();
            let result = decode_op_status(&Bytes::copy_from_slice(&mutated));
            let used = window.finish();
            assert!(
                used <= MAX_ALLOC_BYTES,
                "version {byte:#04x} allocated {used} B"
            );
            match result {
                Err(DbError::Codec(_)) => {}
                Err(e) => panic!("version {byte:#04x}: non-Codec error {e}"),
                Ok(v) => panic!("version {byte:#04x} accepted as {v:?}"),
            }
        }
    });
}

#[test]
fn hostile_ddl_op_status_single_byte_replacements_terminal_seed() {
    // 57-byte seed: full stride (no stride cap needed below 512 B).
    run_mutation_matrix("terminal seed replacement", &seed_succeeded(), 1);
}

#[test]
fn hostile_ddl_op_status_single_byte_replacements_inprogress_seed() {
    run_mutation_matrix("in-progress seed replacement", &seed_in_progress(), 1);
}

#[test]
fn hostile_ddl_op_status_inflated_declared_lengths() {
    run_case("inflated op_id length field is a typed refusal", || {
        // Parse the REAL header: byte 0 is the version, bytes 1..9 are
        // bincode's u64 length for the 16-byte op_id (per the golden test's
        // derivation). Rewrite only that field; never scan raw bytes.
        let original = disk_bytes(&seed_succeeded());
        for len in [17u64, u32::MAX as u64, u64::MAX] {
            let mut mutated = original.clone();
            mutated[1..9].copy_from_slice(&len.to_le_bytes());
            let window = Window::start();
            let result = decode_op_status(&Bytes::copy_from_slice(&mutated));
            let used = window.finish();
            assert!(
                used <= MAX_ALLOC_BYTES,
                "declared len {len} allocated {used} B"
            );
            match result {
                Err(DbError::Codec(_)) => {}
                Err(e) => panic!("declared op_id len {len}: non-Codec error {e}"),
                Ok(v) => panic!(
                    "declared op_id len {len} accepted as {v:?} — parser trusted a \
                     declared length past the buffer, input {}",
                    hex_head(&mutated)
                ),
            }
        }
    });
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// `bincode::deserialize` (installed 1.3.3) is configured with
/// `.allow_trailing_bytes()`, so `decode_op_status` (`ddl_op_log.rs:141`,
/// the `bincode::deserialize::<DiskDdlOpStatus>(&bytes[1..])` call) accepts
/// a producer seed with a nonempty trailing suffix appended, silently
/// ignoring the suffix. The desired strict-full-consumption oracle is that
/// such an input is refused; today the leniency is observed live, and this
/// test is GREEN only once the strict parser is fixed.
///
/// Structure (single decode call — never re-decodes after a refusal):
/// `Err(DbError::Codec(_))` => return (GREEN: strict parser);
/// `Ok(Some(v))` => assert `v == seed`, then panic with the exact finding
/// (file:line and input hex) proving the observed leniency;
/// anything else => panic. Controls prove the input's base is
/// encoder-produced (`encode_disk_status`) and the suffix is exactly one
/// nonempty byte. Case runs separately via its own `run_case`.
#[test]
fn red_hostile_ddl_op_status_trailing_bytes_accepted() {
    run_case(
        "red oracle: seed + nonempty trailing byte must be refused",
        || {
            let seed = seed_in_progress();
            let producer_bytes = disk_bytes(&seed); // control: encoder-produced bytes
            let mut input = producer_bytes.clone();
            input.push(0xa5); // control: exactly one nonempty trailing byte
            assert_eq!(input.len(), producer_bytes.len() + 1);
            assert!(!producer_bytes.is_empty() && input.ends_with(&[0xa5]));
            let input_hex = hex_head(&input);
            let window = Window::start();
            let result = decode_op_status(&Bytes::from(input));
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "red oracle allocated {used} B");
            match result {
                // GREEN path: strict full-consumption parser refuses.
                Err(DbError::Codec(_)) => {}
                Err(e) => panic!("red oracle: non-Codec error {e}, input {input_hex}"),
                Ok(None) => {
                    panic!("red oracle: non-empty input decoded to None, input {input_hex}")
                }
                Ok(Some(value)) => {
                    // Observed leniency today: the appended byte is ignored
                    // (bincode `.allow_trailing_bytes()`, ddl_op_log.rs:141);
                    // the accepted value is exactly the producer seed.
                    assert_eq!(
                        value, seed,
                        "red oracle: accepted value != producer seed — bincode \
                     allow_trailing_bytes leniency at ddl_op_log.rs:141"
                    );
                    panic!(
                        "RED ORACLE FINDING: trailing byte accepted by decode_op_status \
                     (crates/index/shamir-index/src/base_index/infra/ddl_op_log.rs:141) \
                     — bincode allow_trailing_bytes leniency, input {input_hex}"
                    );
                }
            }
        },
    );
}

#[test]
fn hostile_ddl_op_status_pseudo_random_payloads() {
    run_case(
        "pseudo-random payloads terminate with typed outcomes",
        || {
            // Fixed seeds only; N sized so the matrix stays well under budget.
            for seed in [0xdead_beefu64, 0x0f1e_2d3c, 0x1234_abcd] {
                let mut rng = Xorshift::new(seed);
                let mut payload = vec![0x01u8]; // current version byte
                payload.extend((0..96).map(|_| rng.byte()));
                let window = Window::start();
                let result = decode_op_status(&Bytes::copy_from_slice(&payload));
                let used = window.finish();
                assert!(
                    used <= MAX_ALLOC_BYTES,
                    "rng seed {seed:#x} allocated {used} B"
                );
                match result {
                    Err(DbError::Codec(_)) => {}
                    Err(e) => panic!("rng seed {seed:#x}: non-Codec error {e}"),
                    Ok(v) => {
                        // A 1-in-2^768 hit is a valid record: re-encode must be
                        // stable and the value must be fully decoded.
                        let decoded = v.expect("non-empty input yields Some");
                        assert_eq!(disk_bytes(&decoded), payload, "rng seed {seed:#x} unstable");
                    }
                }
            }
        },
    );
}

#[test]
fn hostile_ddl_op_status_store_readback_refuses_tampered_record() {
    run_case(
        "tampered store record surfaces as a typed Codec error",
        || {
            // Real writer + InMemoryStore, then adversarial overwrite of the
            // stored value, then the real reader path (`read_op_status`).
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            let seed = seed_succeeded();
            block_on(write_op_status_with_cap(&store, &seed, usize::MAX))
                .expect("write_op_status_with_cap");
            let key: RecordKey = op_status_key(&seed.op_id);
            let written = block_on(store.get(key.clone())).expect("record present");
            assert_eq!(
                written.as_ref(),
                disk_bytes(&seed).as_slice(),
                "store value is not the encoder's disk form"
            );
            for byte in [0x00u8, 0xff] {
                let mut tampered = written.to_vec();
                tampered[0] = byte;
                block_on(store.set(key.clone(), Bytes::from(tampered.clone())))
                    .expect("overwrite stored value");
                let result = block_on(crate::base_index::infra::ddl_op_log::read_op_status(
                    &store,
                    &seed.op_id,
                ));
                match result {
                    Err(DbError::Codec(_)) => {}
                    Err(e) => panic!("version {byte:#04x} via store: non-Codec error {e}"),
                    Ok(v) => panic!("version {byte:#04x} via store accepted as {v:?}"),
                }
            }
            // After every refusal the record keyset is unchanged: nothing was
            // published or silently deleted by the failed read path.
            let restored = disk_bytes(&seed);
            block_on(store.set(key.clone(), Bytes::from(restored))).expect("restore");
            let back = block_on(crate::base_index::infra::ddl_op_log::read_op_status(
                &store,
                &seed.op_id,
            ))
            .expect("valid record reads back")
            .expect("record present");
            assert_eq!(back, seed);
        },
    );
}

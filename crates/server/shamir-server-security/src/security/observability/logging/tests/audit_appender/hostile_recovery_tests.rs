use super::super::super::{format, recovery, AuditRecoveryError, FjallAuditAppender};
use shamir_connect::server::audit_chain::{AuditChain, AuditChainWriter, AuditEntry};
use shamir_test_diag::FlakeGuard;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const KEY: [u8; 32] = [0x39; 32];
const EVENT: &str = "hostile_recovery_seed";
const WATCHDOG: Duration = Duration::from_secs(30);
/// Cap on the adaptive per-case budget: far below nextest's 180 s slow-timeout
/// kill, so a hostile infinite loop in the recovery code is still caught while
/// slow Fjall opens on a loaded Windows runner are absorbed. Precedent:
/// `every_proper_cert_prefix_refuses_typed` (tests/tls_load_hostile_tests.rs).
const MAX_CASE_BUDGET: Duration = Duration::from_secs(90);
const HEX_LIMIT: usize = 128;
/// Offset stride of the mutation matrices: every case opens a fresh Fjall
/// appender, which costs far more on Windows; the recovery rule under test
/// is OS-independent, so Windows walks every 4th offset.
const MATRIX_STRIDE: usize = if cfg!(windows) { 4 } else { 1 };
const RANDOM_CASES: usize = 8;
const RANDOM_SEED: u64 = 0x243f_6a88_85a3_08d3;
const CHECKPOINT_KEY: &[u8] = &[0];
const CHECKPOINT_KEYSPACE: &str = "last_audit_hmac";
const CHECKPOINT_DB: &str = "audit_checkpoint";

struct Seed {
    bytes: Vec<u8>,
    entry: AuditEntry,
}

fn seed(dir: &Path) -> Seed {
    let appender = FjallAuditAppender::open_strict(dir).unwrap();
    let writer = AuditChainWriter::new(AuditChain::new(KEY), appender);
    let entry = writer
        .append(
            EVENT,
            "test",
            "user",
            "127.0.0.0/24",
            [7; 8],
            "ok",
            rmp_serde::to_vec(&()).unwrap(),
            42,
        )
        .unwrap();
    drop(writer);
    let bytes = fs::read(dir.join("audit.log")).unwrap();
    Seed { bytes, entry }
}

fn checkpoint_seed(dir: &Path) -> Vec<u8> {
    let appender = FjallAuditAppender::open_strict(dir).unwrap();
    let writer = AuditChainWriter::new(AuditChain::new(KEY), appender);
    writer
        .append(
            EVENT,
            "test",
            "user",
            "127.0.0.0/24",
            [7; 8],
            "ok",
            rmp_serde::to_vec(&()).unwrap(),
            42,
        )
        .unwrap();
    let position = writer.chain().checkpoint();
    writer.checkpoint_now().unwrap();
    drop(writer);
    let db = fjall::Database::builder(dir.join(CHECKPOINT_DB))
        .open()
        .unwrap();
    let keyspace = db
        .keyspace(CHECKPOINT_KEYSPACE, fjall::KeyspaceCreateOptions::default)
        .unwrap();
    let row = keyspace.get(CHECKPOINT_KEY).unwrap().unwrap().to_vec();
    assert_eq!(row.len(), 40);
    let mut canonical = position.0.to_be_bytes().to_vec();
    canonical.extend_from_slice(&position.1);
    assert_eq!(row, canonical);
    row
}

fn hex_prefix(input: &[u8]) -> String {
    let mut result = String::new();
    for byte in input.iter().take(HEX_LIMIT) {
        write!(&mut result, "{byte:02x}").unwrap();
    }
    if input.len() > HEX_LIMIT {
        result.push_str("...(truncated)");
    }
    result
}

/// Adaptive per-case budget: the recovery window contains one more Fjall open
/// of the same store, comparable to one seed open, so the fixed 30 s base is
/// padded with 2x the measured seed time for runner variance, capped at
/// MAX_CASE_BUDGET. Seeding itself runs OUTSIDE the watched window: on a loaded
/// Windows runner two full Fjall Database opens can exceed 30 s (same mechanism
/// as `every_proper_cert_prefix_refuses_typed`).
fn adaptive_budget(guard: &FlakeGuard, name: &str, seed_start: Instant) -> Duration {
    let seed_elapsed = seed_start.elapsed();
    guard.note("seed_ms", format!("{name}: {}", seed_elapsed.as_millis()));
    (WATCHDOG + seed_elapsed.mul_f64(2.0)).min(MAX_CASE_BUDGET)
}

/// On timeout the worker is detached, not joined; a CPU loop that never awaits
/// cannot be preempted.
fn case(
    guard: &FlakeGuard,
    name: &str,
    input: &[u8],
    budget: Duration,
    action: impl FnOnce() + Send + 'static,
) {
    let (send, receive) = mpsc::channel();
    let name = name.to_owned();
    let shown = hex_prefix(input);
    guard.mark("worker spawn");
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(action));
            let _ = send.send(outcome.map_err(|_| "worker panicked"));
        })
        .unwrap();
    match receive.recv_timeout(budget) {
        Ok(Ok(())) => {
            worker.join().expect("completed case worker");
            guard.mark("completed");
        }
        Ok(Err(error)) => {
            worker.join().expect("panicked case worker");
            guard.mark("worker panicked");
            panic!("case {name} panicked: {error}; input(hex <=128)={shown}");
        }
        Err(_) => {
            guard.mark("watchdog expired");
            panic!("watchdog expired after {budget:?}: {name}; input(hex <=128)={shown}; worker detached; a CPU loop that never awaits cannot be preempted");
        }
    }
}

fn assert_entry_eq(actual: &AuditEntry, expected: &AuditEntry) {
    assert_eq!(actual.seq, expected.seq);
    assert_eq!(actual.ts_ns, expected.ts_ns);
    assert_eq!(actual.event, expected.event);
    assert_eq!(actual.transport, expected.transport);
    assert_eq!(actual.user, expected.user);
    assert_eq!(actual.ip_subnet, expected.ip_subnet);
    assert_eq!(actual.session_id_prefix, expected.session_id_prefix);
    assert_eq!(actual.result, expected.result);
    assert_eq!(
        actual.details_canonical_msgpack,
        expected.details_canonical_msgpack
    );
    assert_eq!(actual.prev_hmac, expected.prev_hmac);
    assert_eq!(actual.hmac, expected.hmac);
}

fn assert_entries_eq(actual: &[AuditEntry], expected: &[AuditEntry]) {
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(expected) {
        assert_entry_eq(actual, expected);
    }
}

fn recovered_mutation(guard: &FlakeGuard, input: Vec<u8>, expected: AuditEntry, name: String) {
    // Seed on the caller thread, outside the watched window: the seed does a
    // full Fjall open and the recovery window adds another one of the same
    // store, so the fixed 30 s base alone is too tight on loaded Windows runners.
    let seed_start = Instant::now();
    let dir = TempDir::new().unwrap();
    let created = seed(dir.path());
    let budget = adaptive_budget(guard, &name, seed_start);
    let case_input = input.clone();
    let case_name = name.clone();
    case(guard, &case_name, &case_input, budget, move || {
        fs::write(dir.path().join("audit.log"), &input).unwrap();
        match FjallAuditAppender::open_recovered_strict(dir.path(), &KEY, None) {
            Ok((appender, position)) => {
                if input == created.bytes {
                    let actual = recovery::read_log_for_verify(dir.path()).unwrap();
                    assert_entries_eq(&actual, std::slice::from_ref(&expected));
                    assert_eq!(position, (expected.seq + 1, expected.hmac), "{name}");
                    assert_eq!(
                        fs::read(dir.path().join("audit.log")).unwrap(),
                        created.bytes,
                        "{name}"
                    );
                } else {
                    let actual = recovery::read_log_for_verify(dir.path()).unwrap();
                    assert!(
                        actual.is_empty(),
                        "unexpected successful decode: {name}; {actual:?}"
                    );
                    assert_eq!(position, (1, [0; 32]), "{name}");
                    assert!(
                        input.is_empty() || !input.ends_with(b"\n"),
                        "terminated non-seed input accepted: {name}"
                    );
                    assert!(
                        fs::read(dir.path().join("audit.log")).unwrap().is_empty(),
                        "tail not truncated: {name}"
                    );
                }
                drop(appender);
            }
            Err(error) => {
                assert!(
                    matches!(
                        error,
                        AuditRecoveryError::MalformedRecord { .. }
                            | AuditRecoveryError::InvalidCanonicalRecord { .. }
                            | AuditRecoveryError::SequenceGap { .. }
                            | AuditRecoveryError::LinkMismatch { .. }
                            | AuditRecoveryError::HmacMismatch { .. }
                            | AuditRecoveryError::UnterminatedActiveRecord { .. }
                            | AuditRecoveryError::RecordTooLarge { .. }
                    ),
                    "unexpected recovery error for {name}: {error:?}"
                );
                assert_eq!(
                    fs::read(dir.path().join("audit.log")).unwrap(),
                    input,
                    "refusal rewrote log: {name}"
                );
            }
        }
    });
}

struct XorShift64(u64);
impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        for chunk in bytes.chunks_mut(8) {
            let random = self.next().to_le_bytes();
            chunk.copy_from_slice(&random[..chunk.len()]);
        }
        bytes
    }
}

#[test]
fn crate_encoded_seed_is_canonical_and_decodes_to_expected_entry() {
    let guard = FlakeGuard::new("crate_encoded_seed_is_canonical_and_decodes_to_expected_entry");
    // Seed on the caller thread, outside the watched window (see adaptive_budget).
    let seed_start = Instant::now();
    let dir = TempDir::new().unwrap();
    let created = seed(dir.path());
    let budget = adaptive_budget(&guard, "canonical control", seed_start);
    let case_input = created.bytes.clone();
    case(
        &guard,
        "canonical control offset=none byte=none",
        &case_input,
        budget,
        move || {
            assert_entries_eq(
                &recovery::read_log_for_verify(dir.path()).unwrap(),
                std::slice::from_ref(&created.entry),
            );
            let mut canonical = format::entry_to_line(&created.entry);
            canonical.push(b'\n');
            assert_eq!(created.bytes, canonical);
            assert_eq!(fs::read(dir.path().join("audit.log")).unwrap(), canonical);
        },
    );
}

#[test]
fn every_prefix_is_refused_or_follows_torn_tail_rule() {
    let guard = FlakeGuard::new("every_prefix_is_refused_or_follows_torn_tail_rule");
    let dir = TempDir::new().unwrap();
    let created = seed(dir.path());
    for end in (0..created.bytes.len()).step_by(MATRIX_STRIDE) {
        recovered_mutation(
            &guard,
            created.bytes[..end].to_vec(),
            created.entry.clone(),
            format!("prefix offset={end} byte=00"),
        );
    }
}

#[test]
fn replacement_at_every_byte_is_refused_or_follows_torn_tail_rule() {
    let guard = FlakeGuard::new("replacement_at_every_byte_is_refused_or_follows_torn_tail_rule");
    let dir = TempDir::new().unwrap();
    let created = seed(dir.path());
    for offset in (0..created.bytes.len()).step_by(MATRIX_STRIDE) {
        for byte in [0x00, 0xff, 0x7f, 0x80] {
            if created.bytes[offset] == byte {
                continue;
            }
            let mut bytes = created.bytes.clone();
            bytes[offset] = byte;
            recovered_mutation(
                &guard,
                bytes,
                created.entry.clone(),
                format!("replace offset={offset} byte={byte:02x}"),
            );
        }
    }
}

#[test]
fn deterministic_random_samples_are_refused_or_follow_torn_tail_rule() {
    let guard =
        FlakeGuard::new("deterministic_random_samples_are_refused_or_follow_torn_tail_rule");
    let dir = TempDir::new().unwrap();
    let created = seed(dir.path());
    let mut random = XorShift64(RANDOM_SEED);
    for index in 0..RANDOM_CASES {
        let bytes = random.bytes(created.bytes.len().min(256));
        recovered_mutation(
            &guard,
            bytes,
            created.entry.clone(),
            format!("xorshift seed={RANDOM_SEED:#x} sample={index} offset=0 byte=00"),
        );
    }
}

#[test]
fn torn_active_tail_is_tolerated_but_accepted_prefix_corruption_is_refused() {
    let guard =
        FlakeGuard::new("torn_active_tail_is_tolerated_but_accepted_prefix_corruption_is_refused");
    // Seed BOTH fixture dirs on the caller thread, outside the watched windows
    // (see adaptive_budget); each case gets its own measured budget.
    let torn_dir = TempDir::new().unwrap();
    let torn_seed_start = Instant::now();
    let original = seed(torn_dir.path());
    let torn_budget = adaptive_budget(&guard, "torn-active-tail", torn_seed_start);
    let torn = [original.bytes.as_slice(), b"partial"].concat();
    let case_input = torn.clone();
    case(
        &guard,
        "torn-active-tail offset=record-end byte=none",
        &case_input,
        torn_budget,
        move || {
            fs::write(torn_dir.path().join("audit.log"), &torn).unwrap();
            let (appender, position) =
                FjallAuditAppender::open_recovered_strict(torn_dir.path(), &KEY, None).unwrap();
            assert_eq!(position, (original.entry.seq + 1, original.entry.hmac));
            assert_entries_eq(
                &recovery::read_log_for_verify(torn_dir.path()).unwrap(),
                std::slice::from_ref(&original.entry),
            );
            assert_eq!(
                fs::read(torn_dir.path().join("audit.log")).unwrap(),
                original.bytes
            );
            drop(appender);
        },
    );

    let corrupt_dir = TempDir::new().unwrap();
    let corrupt_seed_start = Instant::now();
    let original = seed(corrupt_dir.path());
    let corrupt_budget = adaptive_budget(&guard, "accepted-prefix-corruption", corrupt_seed_start);
    let mut corrupt = original.bytes.clone();
    corrupt[0] ^= 1;
    let case_input = corrupt.clone();
    case(
        &guard,
        "accepted-prefix-corruption offset=0 byte=mutated",
        &case_input,
        corrupt_budget,
        move || {
            fs::write(corrupt_dir.path().join("audit.log"), &corrupt).unwrap();
            let result = FjallAuditAppender::open_recovered_strict(corrupt_dir.path(), &KEY, None);
            assert!(matches!(
                result,
                Err(AuditRecoveryError::MalformedRecord { .. })
                    | Err(AuditRecoveryError::SequenceGap { .. })
                    | Err(AuditRecoveryError::HmacMismatch { .. })
            ));
            assert_eq!(
                fs::read(corrupt_dir.path().join("audit.log")).unwrap(),
                corrupt
            );
        },
    );
}

fn checkpoint_mutation(
    guard: &FlakeGuard,
    name: &str,
    row: Vec<u8>,
    expected_digest_mismatch: bool,
) {
    // Seed on the caller thread, outside the watched window (see adaptive_budget).
    let seed_start = Instant::now();
    let dir = TempDir::new().unwrap();
    let generated = checkpoint_seed(dir.path());
    let budget = adaptive_budget(guard, name, seed_start);
    let case_name = format!("{name} offset=checkpoint-row byte={}", hex_prefix(&row));
    let case_input = row.clone();
    let case_row = row.clone();
    let case_name_for_worker = case_name.clone();
    case(guard, &case_name, &case_input, budget, move || {
        let db = fjall::Database::builder(dir.path().join(CHECKPOINT_DB))
            .open()
            .unwrap();
        let keyspace = db
            .keyspace(CHECKPOINT_KEYSPACE, fjall::KeyspaceCreateOptions::default)
            .unwrap();
        keyspace.insert(CHECKPOINT_KEY, &case_row).unwrap();
        db.persist(fjall::PersistMode::SyncAll).unwrap();
        drop(keyspace);
        drop(db);
        let log_before = fs::read(dir.path().join("audit.log")).unwrap();
        let result = FjallAuditAppender::open_recovered_strict(dir.path(), &KEY, None);
        if expected_digest_mismatch {
            assert!(
                matches!(result, Err(AuditRecoveryError::AnchorMismatch { .. })),
                "{}: {result:?}",
                case_name_for_worker
            );
        } else {
            assert!(
                matches!(result, Err(AuditRecoveryError::MalformedCheckpoint { .. })),
                "{}: {result:?}",
                case_name_for_worker
            );
        }
        assert_eq!(
            fs::read(dir.path().join("audit.log")).unwrap(),
            log_before,
            "log rewritten: {}",
            case_name_for_worker
        );
        let db = fjall::Database::builder(dir.path().join(CHECKPOINT_DB))
            .open()
            .unwrap();
        let keyspace = db
            .keyspace(CHECKPOINT_KEYSPACE, fjall::KeyspaceCreateOptions::default)
            .unwrap();
        assert_eq!(
            keyspace.get(CHECKPOINT_KEY).unwrap().unwrap().to_vec(),
            case_row,
            "checkpoint rewritten: {case_name_for_worker}"
        );
        assert_eq!(generated.len(), 40, "writer checkpoint seed malformed");
    });
}

#[test]
fn malformed_and_trailing_checkpoint_rows_and_digest_mismatch_are_refused_unchanged() {
    let guard = FlakeGuard::new(
        "malformed_and_trailing_checkpoint_rows_and_digest_mismatch_are_refused_unchanged",
    );
    let dir = TempDir::new().unwrap();
    let generated = checkpoint_seed(dir.path());
    let short = generated[..39].to_vec();
    let trailing = [generated.as_slice(), &[0]].concat();
    let mut wrong_digest = generated.clone();
    let last = wrong_digest.len() - 1;
    wrong_digest[last] ^= 1;
    checkpoint_mutation(&guard, "checkpoint-short offset=39 byte=none", short, false);
    checkpoint_mutation(
        &guard,
        "checkpoint-trailing offset=40 byte=00",
        trailing,
        false,
    );
    checkpoint_mutation(
        &guard,
        "checkpoint-digest offset=39 byte=mutated",
        wrong_digest,
        true,
    );
}

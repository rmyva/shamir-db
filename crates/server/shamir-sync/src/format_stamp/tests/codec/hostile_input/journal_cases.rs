//! Hostile inputs for the migration journal reader and writer.
//!
//! Journal bytes always come from this crate's own `JournalWriter`:
//! `create` + `append`, then reading the produced file back (never from a
//! hand-rolled `serde_json::to_vec + LF` helper). Oracles are computed by an
//! independent parse of each mutated LF-delimited line plus the documented
//! complete-prefix / torn-last rules.

use std::fs;

use crate::format_stamp::migration::{
    parse_records, read, JournalParseError, JournalRecord, JournalWriter, MigrationError,
    JOURNAL_FILE_NAME,
};
use crate::format_stamp::tests::codec::hostile_input::rng::{XorShift64, JOURNAL_SEED};
use crate::format_stamp::tests::codec::hostile_input::watch;
use crate::format_stamp::tests::support::dir_snapshot::DirSnapshot;
use crate::format_stamp::tests::support::stamp_fixture::{temp_dir, OTHER_VERSION};

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

fn sample_records() -> Vec<JournalRecord> {
    vec![
        JournalRecord::ChainStarted {
            from_epoch: 1,
            to_epoch: 2,
            binary_version: OTHER_VERSION.to_string(),
            modules: vec!["wal".to_string(), "table".to_string()],
            unix_ms: 1,
        },
        JournalRecord::StepStarted {
            module: "wal".to_string(),
            from_epoch: 1,
            to_epoch: 2,
            unix_ms: 2,
        },
        JournalRecord::StepFinished {
            module: "wal".to_string(),
            unix_ms: 3,
        },
        JournalRecord::ChainFinished {
            to_epoch: 2,
            unix_ms: 4,
        },
    ]
}

/// Journal bytes produced exactly like production: `JournalWriter::create`,
/// one `append` per record, then the file read back
/// (migration/journal/writer.rs:89-91 writes one LF-terminated JSON line per
/// record). No hand-rolled serialization anywhere in these tests.
fn journal_bytes(records: &[JournalRecord]) -> Vec<u8> {
    let dir = temp_dir();
    {
        let writer = JournalWriter::create(dir.path()).expect("create journal");
        for record in records {
            writer.append(record).expect("append record");
        }
    } // drop flushes and closes
    fs::read(dir.path().join(JOURNAL_FILE_NAME)).expect("read produced journal")
}

/// One full LF-delimited line as emitted by `JournalWriter::append` for
/// `record`.
fn journal_line(record: &JournalRecord) -> Vec<u8> {
    let bytes = journal_bytes(std::slice::from_ref(record));
    let end = bytes
        .iter()
        .position(|&byte| byte == b'\n')
        .expect("writer emits an LF-terminated line")
        + 1;
    bytes[..end].to_vec()
}

fn hex_prefix(bytes: &[u8]) -> String {
    let cut = bytes.len().min(128);
    format!(
        "len={} hex(<=128)={}",
        bytes.len(),
        hex::encode(&bytes[..cut])
    )
}

/// Exact expected outcome for a mutated journal, derived independently of the
/// reader under test. The input is split on LF; if it does not end with LF,
/// the last split chunk is the torn tail and is never published, while every
/// preceding chunk is a complete line and must decode, or the reader must
/// refuse at that line (1-based). If it ends with LF, only the empty
/// remainder after the final LF is popped: every earlier complete line must
/// decode, and the final complete line is kept when it decodes, dropped when
/// damaged. Empty input yields no records.
#[derive(Debug, Clone, PartialEq)]
enum JournalWant {
    /// Decoded records must equal these values exactly.
    Ok(Vec<JournalRecord>),
    /// Must be refused with `JournalParseError { line, .. }`.
    ErrLine(usize),
}

fn expected_outcome(mutated: &[u8]) -> JournalWant {
    let terminated = mutated.ends_with(b"\n");
    let mut split: Vec<&[u8]> = mutated.split(|&byte| byte == b'\n').collect();
    // With a trailing LF the popped element is the empty remainder; without
    // one it is the torn tail. Either way it is never parsed or published.
    let torn = split.pop();
    debug_assert!(if terminated {
        torn == Some(&b""[..])
    } else {
        true
    });
    // Every remaining element is a complete (LF-terminated) line. All of them
    // must decode except the final complete line of a terminated input, which
    // is kept when it decodes and dropped when damaged. An empty input has no
    // complete lines at all and yields no records.
    let last_index = split.len().checked_sub(1);
    let mut expected = Vec::new();
    for (index, line) in split.iter().enumerate() {
        let final_complete_line = terminated && Some(index) == last_index;
        match serde_json::from_slice::<JournalRecord>(line) {
            Ok(record) => expected.push(record),
            Err(_) if final_complete_line => {} // damaged final record is dropped
            Err(_) => return JournalWant::ErrLine(index + 1), // 1-based
        }
    }
    JournalWant::Ok(expected)
}

fn assert_journal_want(mutated: &[u8], want: &JournalWant, label: &str) {
    let diagnostic = || format!("case {label}: input {}", hex_prefix(mutated));
    match (parse_records(mutated), want) {
        (Ok(parsed), JournalWant::Ok(expected)) => assert_eq!(
            parsed,
            *expected,
            "case {label}: decoded values differ from the independently computed oracle; {}",
            diagnostic()
        ),
        (Ok(parsed), want @ JournalWant::ErrLine(expected_line)) => panic!(
            "case {label}: damage accepted as {} records although a refusal at line \
             {expected_line} is required; {want:?}; {}",
            parsed.len(),
            diagnostic()
        ),
        (Err(JournalParseError { line, message }), JournalWant::ErrLine(expected_line)) => {
            assert_eq!(
                line,
                *expected_line,
                "case {label}: refusal names the wrong line ({message}); oracle wants line \
             {expected_line}; {}",
                diagnostic()
            )
        }
        (Err(error), want @ JournalWant::Ok(_)) => panic!(
            "case {label}: damage refused at line {} ({}) although the oracle ({want:?}) \
             requires tolerance; {}",
            error.line,
            error.message,
            diagnostic()
        ),
    }
}

#[test]
fn hostile_journal_accepted_seed_control_round_trips() {
    let records = sample_records();
    let bytes = journal_bytes(&records);
    let label = "accepted journal control";
    let case_bytes = bytes.clone();
    watch::run_case(label, &bytes, move || {
        let parsed = parse_records(&case_bytes).expect("seed journal must parse");
        assert_eq!(parsed, records, "decoded journal values differ from seed");
    });
}

#[test]
fn hostile_journal_every_proper_prefix_is_tolerated_or_refused() {
    let records = sample_records();
    let bytes = journal_bytes(&records);
    for len in 0..bytes.len() {
        let prefix = bytes[..len].to_vec();
        // Independent oracle: complete lines must decode, a torn final line
        // is dropped; the accepted value is the exact decoded prefix.
        let want = expected_outcome(&prefix);
        let label = format!("journal prefix len {len}");
        let case_label = label.clone();
        let case_prefix = prefix.clone();
        watch::run_case(&label, &prefix, move || {
            assert_journal_want(&case_prefix, &want, &case_label);
        });
    }
}

#[test]
fn hostile_journal_torn_last_record_is_tolerated() {
    let records = sample_records();
    let bytes = journal_bytes(&records);
    let last_line_len = journal_line(records.last().expect("seed records")).len();
    for cut in 1..last_line_len {
        let torn = bytes[..bytes.len() - cut].to_vec();
        let want = expected_outcome(&torn);
        let label = format!("journal torn tail cut {cut}");
        let case_label = label.clone();
        let case_torn = torn.clone();
        watch::run_case(&label, &torn, move || {
            assert_journal_want(&case_torn, &want, &case_label);
        });
    }
}

#[test]
fn hostile_journal_single_byte_replacements_have_exact_oracles() {
    let records = sample_records();
    let bytes = journal_bytes(&records);
    for offset in 0..bytes.len() {
        for byte in REPLACEMENTS {
            if bytes[offset] == byte {
                continue; // a flip that does not change the byte is skipped
            }
            let mut mutated = bytes.clone();
            mutated[offset] = byte;
            let want = expected_outcome(&mutated);
            let label = format!("journal offset {offset} byte {byte:#04x}");
            let case_label = label.clone();
            let case_mutated = mutated.clone();
            watch::run_case(&label, &mutated, move || {
                assert_journal_want(&case_mutated, &want, &case_label);
            });
        }
    }
}

/// Deterministic pseudo-random mutations of a real `JournalWriter`-produced
/// journal, driven by the fixed `JOURNAL_SEED` xorshift from rng.rs. Each
/// mutated input is compared against the independently computed oracle via
/// `expected_outcome` + `assert_journal_want` under the watchdog, with the
/// seed and mutation index in the label so diagnostics are reproducible.
#[test]
fn hostile_journal_seeded_mutations_match_oracle() {
    let records = sample_records();
    let bytes = journal_bytes(&records);
    let mut rng = XorShift64::new(JOURNAL_SEED);
    const CASES: usize = 200;
    for case in 0..CASES {
        let mut mutated = bytes.clone();
        let flips = (rng.next_u64() as usize % 8) + 1;
        for _ in 0..flips {
            let offset = rng.next_u64() as usize % mutated.len();
            mutated[offset] = rng.next_byte();
        }
        let want = expected_outcome(&mutated);
        let label = format!("seeded journal mutation {case} (seed {JOURNAL_SEED:#x})");
        let case_label = label.clone();
        let case_mutated = mutated.clone();
        watch::run_case(&label, &mutated, move || {
            assert_journal_want(&case_mutated, &want, &case_label);
        });
    }
}

/// FINDING: migration/journal/reader.rs:23-54 has no line-length or
/// record-count cap, and journal::read (reader.rs:60) materializes the whole
/// file with fs::read before parsing, so a gigabyte journal is fully
/// allocated. Asserted here only at bounded sizes. The seed line comes from
/// a real `JournalWriter::append` and is repeated to build the 5,000-record
/// input, so no 5,000 fsyncs are needed; the oracle still decodes every
/// record value independently.
#[test]
fn hostile_journal_many_tiny_records_parse_within_bounds() {
    const COUNT: u64 = 5_000;
    let count = usize::try_from(COUNT).expect("COUNT fits usize");
    let seed_record = JournalRecord::StepFinished {
        module: "m".to_string(),
        unix_ms: 0,
    };
    let line = journal_line(&seed_record);
    let mut bytes = Vec::with_capacity(line.len() * count);
    for _ in 0..COUNT {
        bytes.extend_from_slice(&line);
    }
    // Independent oracle: repeat the decoded seed record COUNT times.
    let expected: Vec<JournalRecord> = std::iter::repeat_n(seed_record.clone(), count).collect();
    let label = format!("{COUNT} tiny journal records");
    let case_label = label.clone();
    let case_bytes = bytes.clone();
    watch::run_case(&label, &bytes, move || {
        let parsed = parse_records(&case_bytes)
            .unwrap_or_else(|error| panic!("case {case_label}: refused: {}", error.message));
        assert_eq!(
            parsed.len(),
            count,
            "case {case_label}: record count mismatch"
        );
        assert_eq!(
            parsed, expected,
            "case {case_label}: decoded values differ from the repeated seed record"
        );
    });
}

#[test]
fn hostile_journal_one_very_long_line_is_refused_with_line_number() {
    let records = sample_records();
    let mut bytes = journal_bytes(&records[..1]);
    bytes.extend(std::iter::repeat_n(b' ', 1_000_000));
    bytes.push(b'\n');
    bytes.extend_from_slice(&journal_bytes(&records[2..]));
    let label = "journal with a 1 MiB middle line";
    let case_bytes = bytes.clone();
    watch::run_case(label, &bytes, move || {
        assert_journal_want(&case_bytes, &JournalWant::ErrLine(2), label);
    });
}

#[test]
fn hostile_journal_disk_round_trip_and_refusal_writes_nothing() {
    let dir = temp_dir();
    let records = sample_records();
    let bytes = journal_bytes(&records);
    {
        let writer = JournalWriter::create(dir.path()).expect("create journal");
        for record in &records {
            writer.append(record).expect("append record");
        }
    }
    // The producer `read` round trip is a file-reader operation and runs
    // under the watchdog like every other read; only writer setup stays
    // outside.
    let round_trip_path = dir.path().to_path_buf();
    let round_trip_records = records.clone();
    watch::run_case("produced journal disk round trip", &bytes, move || {
        let parsed = read(&round_trip_path).expect("read produced journal");
        assert_eq!(
            parsed, round_trip_records,
            "disk round trip must preserve decoded values"
        );
    });

    // Damage inside the accepted prefix: both the reader and open_existing
    // must refuse, and neither may write anything. The oracle itself runs
    // under the watchdog, with offset and replacement byte in its label so
    // inner diagnostics carry both.
    const DAMAGE_OFFSET: usize = 1;
    const DAMAGE_BYTE: u8 = 0x00;
    let mut damaged = bytes.clone();
    damaged[DAMAGE_OFFSET] = DAMAGE_BYTE; // the quote opening the "kind" key of line 1
    fs::write(dir.path().join(JOURNAL_FILE_NAME), &damaged).expect("write damaged journal");
    let before = DirSnapshot::take(dir.path());
    let path = dir.path().to_path_buf();
    let label = format!("damaged journal prefix offset {DAMAGE_OFFSET} byte {DAMAGE_BYTE:#04x}");
    let case_label = label.clone();
    let case_damaged = damaged.clone();
    watch::run_case(&label, &damaged, move || {
        assert_journal_want(&case_damaged, &expected_outcome(&case_damaged), &case_label);
        assert!(
            read(&path).is_err(),
            "case damaged prefix: reader accepted a damaged prefix"
        );
        match JournalWriter::open_existing(&path) {
            Err(MigrationError::Journal { .. }) => {}
            Ok(_) => panic!("case damaged prefix: open_existing accepted a damaged prefix"),
            Err(other) => panic!("case damaged prefix: open_existing returned {other:?}"),
        }
    });
    before.assert_unchanged(dir.path());
}

/// Documented tolerance: a torn tail is discarded (truncated) on open, so the
/// file after `open_existing` holds exactly the accepted prefix bytes.
#[test]
fn hostile_journal_open_existing_truncates_only_the_torn_tail() {
    let dir = temp_dir();
    let records = sample_records();
    let bytes = journal_bytes(&records);
    let last_line_len = journal_line(records.last().expect("seed records")).len();
    let torn = &bytes[..bytes.len() - 5];
    let want = expected_outcome(torn);
    fs::write(dir.path().join(JOURNAL_FILE_NAME), torn).expect("write torn journal");
    let before = DirSnapshot::take(dir.path());
    // open_existing, the metadata read and the post-truncation file read are
    // all file-reader operations and run under the watchdog with the torn
    // input as diagnostic; setup and the DirSnapshot comparison stay outside.
    let path = dir.path().to_path_buf();
    let case_torn = torn.to_vec();
    let case_want = want.clone();
    let expected_len = bytes.len() - last_line_len;
    watch::run_case(
        "open_existing truncates only the torn tail",
        &case_torn,
        move || {
            let writer = JournalWriter::open_existing(&path).expect("open torn journal");
            drop(writer);
            let len = fs::metadata(path.join(JOURNAL_FILE_NAME))
                .expect("journal metadata")
                .len();
            assert_eq!(
                usize::try_from(len).expect("file length fits usize"),
                expected_len,
                "open_existing must truncate exactly the torn tail"
            );
            let parsed = read(&path).expect("read truncated journal");
            match &case_want {
                JournalWant::Ok(expected) => {
                    assert_eq!(
                        parsed, *expected,
                        "truncated journal values differ from oracle"
                    )
                }
                JournalWant::ErrLine(line) => {
                    panic!("oracle expected a refusal at line {line}, reader tolerated the tail")
                }
            }
        },
    );
    before.assert_unchanged_except_top_level_files(dir.path(), &[JOURNAL_FILE_NAME]);
}

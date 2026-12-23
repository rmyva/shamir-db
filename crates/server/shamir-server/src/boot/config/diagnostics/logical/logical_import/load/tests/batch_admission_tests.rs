//! Exact admission arithmetic tests, with each byte charge measured by shamir-wal's encoder.

use bytes::Bytes;
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalOpV2};

use super::super::record::{admission_for, Admission};

const CAP: u64 = 32 * 1024 * 1024;

/// The table token the import charges for a real table. Postcard encodes it as
/// a LEB128 varint, so a 64-bit hash costs 1..=10 bytes — never the fixed 8 of
/// the bincode generation these lengths were once modelled on.
fn table_token() -> u64 {
    shamir_db::engine::table::table_token_for("table")
}

fn put(body_len: usize) -> WalOpV2 {
    WalOpV2::Put {
        table_id_interned: table_token(),
        rid: RecordId([0; 16]),
        body: Bytes::from(vec![b'x'; body_len]),
    }
}
fn fixed_entry() -> WalEntryV2 {
    WalEntryV2 {
        txn_id: 0,
        repo_id_interned: 0,
        started_at_ns: 0,
        commit_version: 0,
        ops: vec![WalOpV2::CounterDelta {
            table_id_interned: table_token(),
            delta: 0,
        }],
        interner_delta: vec![],
        event: Some(shamir_wal::WalEventHeader {
            repo: "repo".into(),
            actor: Actor::System,
            tx_id: 0,
            timestamp_ns: 0,
            table_names: vec![(table_token(), "table".into())],
            extra_changes: vec![],
        }),
    }
}
fn fixed() -> u64 {
    fixed_entry().encoded_len().unwrap() as u64
}

/// Encoded row charge of the SMALLEST length that still exceeds a 512th of the
/// cap (`CAP / 512 = 65_536`), so 512 such rows cross the BYTE bound and the
/// split at row 512 is decided by bytes rather than by `RECORDS_PER_TX`.
///
/// The body length is solved against the real `WalOpV2::encoded_len` instead of
/// a hand-written byte model: a Postcard `Put` is a one-byte variant tag, a
/// varint table token, a varint length plus the 16-byte rid and a varint body
/// length, so the bincode-era 65_504 literal no longer lands on that boundary.
/// Every candidate below keeps the three-byte body-length varint, so the
/// encoded length moves one byte per body byte and the step lands on `target`
/// exactly.
fn row_just_above_a_512th_of_the_cap() -> u64 {
    let target = CAP / 512 + 1;
    let mut body_len = (CAP / 512) as usize;
    loop {
        let encoded = put(body_len).encoded_len() as u64;
        if encoded == target {
            return encoded;
        }
        if encoded > target {
            body_len -= (encoded - target) as usize;
        } else {
            body_len += (target - encoded) as usize;
        }
    }
}

#[test]
fn count_cap_and_small_rows_use_encoder_lengths() {
    let row = put(8192).encoded_len() as u64;
    let empty_fixed = fixed();
    assert_eq!(
        admission_for(0, 0, row, 0, empty_fixed, CAP).0,
        Admission::Stage
    );
    assert_eq!(
        admission_for(511, row * 511, row, 0, empty_fixed, CAP).0,
        Admission::Stage
    );
    assert_eq!(
        admission_for(512, row * 512, row, 0, empty_fixed, CAP).0,
        Admission::CommitFirst
    );
}

#[test]
fn persisted_delta_is_a_distinct_admission_term() {
    let row = put(40 * 1024 * 1024).encoded_len() as u64;
    assert_eq!(
        admission_for(0, 0, row, 1024, fixed(), CAP).0,
        Admission::PersistFirst
    );
    assert_eq!(
        admission_for(0, 0, row, 0, fixed(), CAP).0,
        Admission::Refuse
    );
}

#[test]
fn encoded_cap_is_inclusive() {
    let fixed = fixed();
    let empty_row_len = put(0).encoded_len() as u64;
    let mut body_len = (CAP - fixed - empty_row_len) as usize;
    let exact_row_len = loop {
        let encoded = put(body_len).encoded_len() as u64;
        let complete = fixed + encoded;
        if complete == CAP {
            break encoded;
        }
        if complete > CAP {
            body_len -= (complete - CAP) as usize;
        } else {
            body_len += (CAP - complete) as usize;
        }
    };
    assert_eq!(fixed + exact_row_len, CAP);
    assert_eq!(
        admission_for(0, 0, exact_row_len, 0, fixed, CAP),
        (Admission::Stage, CAP)
    );
    assert_eq!(
        admission_for(0, 0, exact_row_len + 1, 0, fixed, CAP).0,
        Admission::Refuse
    );
}

#[test]
fn batch_of_rows_above_a_512th_of_the_cap_splits_before_row_512() {
    let row = row_just_above_a_512th_of_the_cap();
    let empty_fixed = fixed();
    let mut pending = 0;
    let mut batch = 0u64;
    let mut commit_count = 0;
    let mut split_at = 0;
    for ordinal in 1..=512 {
        let (decision, _) = admission_for(pending, batch, row, 0, empty_fixed, CAP);
        if decision == Admission::CommitFirst {
            commit_count += 1;
            split_at = ordinal;
            pending = 0;
            batch = 0;
        }
        assert_eq!(
            admission_for(pending, batch, row, 0, empty_fixed, CAP).0,
            Admission::Stage
        );
        pending += 1;
        batch += row;
    }
    assert_eq!(commit_count, 1);
    assert_eq!(split_at, 512);
}

#[test]
fn counted_entry_operations_split_before_row_512() {
    let row = row_just_above_a_512th_of_the_cap();
    let fixed = fixed();
    let rows_512 = fixed + row * 512;
    assert!(rows_512 > CAP);
    assert_eq!(
        admission_for(511, row * 511, row, 0, fixed, CAP).0,
        Admission::CommitFirst
    );
}

#[test]
fn tiny_test_cap_requires_persist_then_refuses_an_empty_batch_row() {
    let row = put(1).encoded_len() as u64;
    assert_eq!(
        admission_for(0, 0, row, 16, fixed(), 1).0,
        Admission::PersistFirst
    );
    assert_eq!(admission_for(0, 0, row, 0, fixed(), 1).0, Admission::Refuse);
}

#[test]
fn admission_total_is_the_sum_of_encoder_measured_terms() {
    let fixed = fixed();
    let row1 = put(257).encoded_len() as u64;
    let row2 = put(8191).encoded_len() as u64;
    let mut with_delta = fixed_entry();
    with_delta.interner_delta = vec![(7, "field-name".to_owned(), 11)];
    let delta = with_delta.encoded_len().unwrap() as u64 - fixed;
    let expected = fixed + row1 + row2 + delta;
    let (decision, actual_bound) = admission_for(1, row1, row2, delta, fixed, CAP);
    assert_eq!(decision, Admission::Stage);
    assert_eq!(actual_bound, expected);
}

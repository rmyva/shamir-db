//! Exact admission arithmetic tests, with each byte charge measured by shamir-wal's encoder.

use bytes::Bytes;
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalOpV2};

use super::super::stage_load::{admission_for, Admission};

const CAP: u64 = 32 * 1024 * 1024;
fn put(body_len: usize) -> WalOpV2 {
    WalOpV2::Put {
        table_id_interned: 0,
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
            table_id_interned: 0,
            delta: 0,
        }],
        interner_delta: vec![],
        event: Some(shamir_wal::WalEventHeader {
            repo: "repo".into(),
            actor: Actor::System,
            tx_id: 0,
            timestamp_ns: 0,
            table_names: vec![(0, "table".into())],
            extra_changes: vec![],
        }),
    }
}
fn fixed() -> u64 {
    fixed_entry().encoded_len().unwrap() as u64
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
fn batch_of_65504_byte_bodies_splits_before_row_512() {
    let row = put(65_504).encoded_len() as u64;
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
    let row = put(65_504).encoded_len() as u64;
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

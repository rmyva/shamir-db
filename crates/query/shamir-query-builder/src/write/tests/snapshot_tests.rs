//! `DictionarySnapshot` codec tests: the BatchOp-60 reply payload
//! `{1:Inc, 2:W, 3:[[F,name]…]}` (FK1 §B.2), with pinned expected bytes.

use crate::write::dict::snapshot::{DictionarySnapshot, SnapshotError};
use crate::write::field_dictionary::{DictError, LocalFieldDictionary};

fn sample() -> DictionarySnapshot {
    DictionarySnapshot {
        repo: "main".to_owned(),
        inc: [0xab; 16],
        watermark: 5,
        pairs: vec![(1, "a".to_owned()), (300, "b".to_owned())],
    }
}

#[test]
fn encode_matches_pinned_bytes() {
    let bytes = sample().encode().unwrap();
    let mut expected = vec![0x83, 0x01, 0xc4, 0x10];
    expected.extend([0xab; 16]);
    expected.extend([0x02, 0x05, 0x03, 0x92]);
    expected.extend([0x92, 0x01, 0xa1, b'a']);
    expected.extend([0x92, 0xcd, 0x01, 0x2c, 0xa1, b'b']);
    assert_eq!(bytes, expected);
}

#[test]
fn empty_dictionary_encodes_watermark_zero() {
    let bytes = DictionarySnapshot {
        repo: "main".to_owned(),
        inc: [0; 16],
        watermark: 0,
        pairs: vec![],
    }
    .encode()
    .unwrap();
    let mut expected = vec![0x83, 0x01, 0xc4, 0x10];
    expected.extend([0; 16]);
    expected.extend([0x02, 0x00, 0x03, 0x90]);
    assert_eq!(bytes, expected);
}

#[test]
fn decode_round_trips_and_attaches_repo() {
    let bytes = sample().encode().unwrap();
    let decoded = DictionarySnapshot::decode("main", &bytes).unwrap();
    assert_eq!(decoded, sample());
}

#[test]
fn decode_refuses_malformed_shapes() {
    let good = sample().encode().unwrap();
    // Trailing bytes.
    let mut trailing = good.clone();
    trailing.push(0x00);
    assert!(matches!(
        DictionarySnapshot::decode("main", &trailing),
        Err(SnapshotError::TrailingBytes)
    ));
    // Signed member key (negative fixint marker).
    let mut signed = good.clone();
    signed[1] = 0xff;
    assert!(DictionarySnapshot::decode("main", &signed).is_err());
    // Unknown member (append member 4).
    let mut unknown = vec![0x84u8];
    unknown.extend_from_slice(&good[1..]);
    unknown.extend([0x04, 0x01]);
    assert!(DictionarySnapshot::decode("main", &unknown).is_err());
    // Missing member 2 (watermark).
    let missing = [0x82, 0x01, 0xc4, 0x10]
        .into_iter()
        .chain([0xab; 16])
        .chain([0x03, 0x90])
        .collect::<Vec<u8>>();
    assert!(DictionarySnapshot::decode("main", &missing).is_err());
    // Wrong Inc width (BIN1).
    let wrong_inc = vec![0x83, 0x01, 0xc4, 0x01, 0x01, 0x02, 0x05, 0x03, 0x90];
    assert!(DictionarySnapshot::decode("main", &wrong_inc).is_err());
    // Float watermark.
    let float_w = vec![0x83, 0x01, 0xc4, 0x10]
        .into_iter()
        .chain([0xab; 16])
        .chain([
            0x02, 0xcb, 0x40, 0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x90,
        ])
        .collect::<Vec<u8>>();
    assert!(DictionarySnapshot::decode("main", &float_w).is_err());
    // Pair encoded as a map instead of a two-element array.
    let pair_map = vec![0x83, 0x01, 0xc4, 0x10]
        .into_iter()
        .chain([0xab; 16])
        .chain([0x02, 0x05, 0x03, 0x91, 0x81, 0x01, 0xa1, b'a'])
        .collect::<Vec<u8>>();
    assert!(DictionarySnapshot::decode("main", &pair_map).is_err());
}

#[test]
fn from_snapshot_and_apply_snapshot_validate() {
    let snapshot = sample();
    let dict = LocalFieldDictionary::from_snapshot(snapshot.clone()).unwrap();
    assert_eq!(dict.len(), 2);
    assert_eq!(dict.incarnation(), Some([0xab; 16]));
    assert_eq!(dict.watermark(), 5);

    // Inc mismatch.
    let mut other_inc = snapshot.clone();
    other_inc.inc = [0x01; 16];
    let mut dict = dict;
    assert_eq!(dict.apply_snapshot(&other_inc), Err(DictError::IncMismatch));

    // Watermark regression under the same Inc.
    let mut stale = snapshot.clone();
    stale.watermark = 4;
    assert_eq!(
        dict.apply_snapshot(&stale),
        Err(DictError::WatermarkRegression)
    );

    // Conflicting ID across spellings in one snapshot.
    let mut dup = snapshot.clone();
    dup.pairs.push((1, "c".to_owned()));
    assert_eq!(dict.apply_snapshot(&dup), Err(DictError::DuplicateId(1)));

    // Conflicting spelling with a different ID in one snapshot.
    let mut conflicting = snapshot.clone();
    conflicting.pairs.push((9, "a".to_owned()));
    assert_eq!(
        dict.apply_snapshot(&conflicting),
        Err(DictError::ConflictingMapping("a".to_owned()))
    );

    // Zero ID.
    let mut zero = snapshot;
    zero.pairs.push((0, "z".to_owned()));
    assert_eq!(
        dict.apply_snapshot(&zero),
        Err(DictError::InvalidFieldId(0))
    );
}

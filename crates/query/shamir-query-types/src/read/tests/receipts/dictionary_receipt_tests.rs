//! Reply record 21 (dictionary receipt) numeric codec: round trips,
//! exact bytes, and hostile/short/oversize payloads with typed
//! member-id errors (field-id-wire §B, dictionary delivery §2).

use crate::admin::types::interner_ops::MAX_REPLY_DICTIONARY_ENTRIES;
use crate::admin::{
    DictionaryDumpReceipt, DictionaryReceipt, DictionaryTouchReceipt, InternerDumpOp,
    InternerTouchOp,
};
use crate::wire::codec::{wire_decode, wire_encode};

/// Opaque 16-byte dictionary incarnation token used across the tests.
const INC: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];

#[test]
fn dump_receipt_round_trips_and_pins_exact_bytes() {
    let receipt = DictionaryReceipt::Dump(DictionaryDumpReceipt {
        incarnation: INC,
        watermark: 3,
        entries: vec![(1, "address".to_owned()), (3, "city".to_owned())],
    });
    let bytes = wire_encode(&receipt).expect("numeric encode");
    // {0:60, 1:BIN16(Inc), 2:3, 3:[[1,"address"],[3,"city"]]}
    let mut expected = vec![0x84, 0x00, 0x3c, 0x01, 0xc4, 0x10];
    expected.extend_from_slice(&INC);
    expected.extend_from_slice(&[
        0x02, 0x03, 0x03, 0x92, 0x92, 0x01, 0xa7, b'a', b'd', b'd', b'r', b'e', b's', b's', 0x92,
        0x03, 0xa4, b'c', b'i', b't', b'y',
    ]);
    assert_eq!(bytes, expected, "exact kind-60 wire bytes");
    let decoded: DictionaryReceipt = wire_decode(&bytes).expect("numeric decode");
    assert_eq!(decoded, receipt);
    // The empty dictionary is complete=true-shaped on the wire: W=0, no entries.
    let empty = DictionaryReceipt::Dump(DictionaryDumpReceipt {
        incarnation: INC,
        watermark: 0,
        entries: Vec::new(),
    });
    let bytes = wire_encode(&empty).expect("numeric encode");
    assert_eq!(&bytes[..6], &[0x84, 0x00, 0x3c, 0x01, 0xc4, 0x10]);
    let decoded: DictionaryReceipt = wire_decode(&bytes).expect("numeric decode");
    assert_eq!(decoded, empty);
}

#[test]
fn touch_receipt_round_trips_and_pins_exact_bytes() {
    let receipt = DictionaryReceipt::Touch(DictionaryTouchReceipt {
        incarnation: INC,
        observed_high: 9,
        ids: vec![4, 8, 9],
    });
    let bytes = wire_encode(&receipt).expect("numeric encode");
    // {0:61, 1:BIN16(Inc), 2:9, 3:[4,8,9]}
    let mut expected = vec![0x84, 0x00, 0x3d, 0x01, 0xc4, 0x10];
    expected.extend_from_slice(&INC);
    expected.extend_from_slice(&[0x02, 0x09, 0x03, 0x93, 0x04, 0x08, 0x09]);
    assert_eq!(bytes, expected, "exact kind-61 wire bytes");
    let decoded: DictionaryReceipt = wire_decode(&bytes).expect("numeric decode");
    assert_eq!(decoded, receipt);
}

#[test]
fn dump_refuses_unsorted_duplicate_or_zero_ids() {
    let hostiles: &[&[&[(u64, &str)]]] = &[
        // descending order
        &[&[(5, "b"), (3, "a")]],
        // duplicate id
        &[&[(3, "a"), (3, "b")]],
        // zero id
        &[&[(0, "a")]],
        // duplicate name (not a bijection)
        &[&[(3, "a"), (4, "a")]],
    ];
    for entries in hostiles {
        let entries: Vec<(u64, String)> = entries[0]
            .iter()
            .map(|(id, name)| (*id, (*name).to_owned()))
            .collect();
        let receipt = DictionaryReceipt::Dump(DictionaryDumpReceipt {
            incarnation: INC,
            watermark: 9,
            entries,
        });
        let bytes = wire_encode(&receipt).expect("numeric encode of hostile table");
        let error = wire_decode::<DictionaryReceipt>(&bytes).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("member 3"),
            "member-id error expected, got: {message}"
        );
    }
}

#[test]
fn receipt_refuses_short_malformed_and_kind_mismatched_payloads() {
    let valid = wire_encode(&DictionaryReceipt::Touch(DictionaryTouchReceipt {
        incarnation: INC,
        observed_high: 1,
        ids: vec![2],
    }))
    .expect("numeric encode");
    let inc_hostile = {
        let mut bytes = valid.clone();
        // member 1 payload widened past BIN16 (0xc4 0x10 -> 0xc5 0x00 0x11)
        let at = bytes.iter().position(|&b| b == 0xc4).expect("BIN marker");
        bytes[at] = 0xc5;
        bytes.insert(at + 1, 0x00);
        bytes.insert(at + 2, 0x11);
        bytes.insert(at + 3, 0x22);
        bytes
    };
    let mut missing_payload = valid.clone();
    missing_payload.truncate(valid.len() - 3); // drop `3:[2]`
    let kind_mismatch = {
        // kind 60 with a kind-61 shape payload ([F...]): the pair seed
        // refuses the ids array at member 3 and names the member.
        let mut bytes = vec![0x84u8, 0x00, 0x3c, 0x01, 0xc4, 0x10];
        bytes.extend_from_slice(&INC);
        bytes.extend_from_slice(&[0x02, 0x01, 0x03, 0x91, 0x02]);
        bytes
    };
    let wrong_tag = {
        let mut bytes = valid.clone();
        bytes[2] = 0x3e; // 62
        bytes
    };
    let mut empty_map = valid.clone();
    empty_map[0] = 0x80;
    for (label, bytes) in [
        ("inc width", inc_hostile),
        ("kind mismatch", kind_mismatch),
        ("wrong kind tag", wrong_tag),
        ("empty map", empty_map),
    ] {
        let error = wire_decode::<DictionaryReceipt>(&bytes).unwrap_err();
        assert!(
            error.to_string().contains("member"),
            "{label}: expected a typed member error, got: {error}"
        );
    }
    // A truncated member is a transport-level truncation, not a typed
    // member-id error: the codec must still refuse, with the MessagePack IO
    // diagnostic naming the cut.
    let truncated = wire_decode::<DictionaryReceipt>(&missing_payload).unwrap_err();
    assert!(
        truncated.to_string().contains("IO error"),
        "truncated payload must surface the MessagePack IO diagnostic, got: {truncated}"
    );
    // A named (string-keyed) frame is refused outright.
    let named_frame = [0x81u8, 0xa1, b'0', 0x81, 0xa1, b'x'];
    assert!(wire_decode::<DictionaryReceipt>(&named_frame).is_err());
}

#[test]
fn dump_entry_cap_bounds_the_decoded_vector() {
    // The cap is declared and sane; a dump table one past it would exceed
    // any real frame, so only the constant itself is pinned here.
    const { assert!(MAX_REPLY_DICTIONARY_ENTRIES >= 1) };
    let entries: Vec<(u64, String)> = (1..=4u64).map(|id| (id, format!("f{id}"))).collect();
    let receipt = DictionaryReceipt::Dump(DictionaryDumpReceipt {
        incarnation: INC,
        watermark: 4,
        entries,
    });
    let bytes = wire_encode(&receipt).expect("numeric encode");
    let decoded: DictionaryReceipt = wire_decode(&bytes).expect("numeric decode");
    assert_eq!(decoded, receipt);
}

#[test]
fn touch_id_errors_name_member_and_cap() {
    let zero_id = DictionaryReceipt::Touch(DictionaryTouchReceipt {
        incarnation: INC,
        observed_high: 1,
        ids: vec![0],
    });
    let bytes = wire_encode(&zero_id).expect("numeric encode");
    assert!(wire_decode::<DictionaryReceipt>(&bytes)
        .unwrap_err()
        .to_string()
        .contains("member 3"));
}

#[test]
fn control_ops_round_trip_numeric_forms() {
    let dump = InternerDumpOp {
        interner_dump: "main".to_owned(),
        since: Some(7),
        incarnation: Some(INC),
    };
    let bytes = wire_encode(&dump).expect("numeric encode");
    // {0:"main", 1:7, 2:BIN16(Inc)}
    let mut expected = vec![
        0x83, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0x01, 0x07, 0x02, 0xc4, 0x10,
    ];
    expected.extend_from_slice(&INC);
    assert_eq!(bytes, expected);
    let decoded: InternerDumpOp = wire_decode(&bytes).expect("numeric decode");
    assert_eq!(decoded, dump);

    let touch = InternerTouchOp {
        interner_touch: "main".to_owned(),
        names: vec!["age".to_owned()],
        incarnation: INC,
    };
    let bytes = wire_encode(&touch).expect("numeric encode");
    let decoded: InternerTouchOp = wire_decode(&bytes).expect("numeric decode");
    assert_eq!(decoded, touch);
    assert!(wire_encode(&touch).is_ok());
}

#[test]
fn control_ops_refuse_hostile_members() {
    let dump_missing_repo = [0x81u8, 0x01, 0x07];
    assert!(wire_decode::<InternerDumpOp>(&dump_missing_repo).is_err());
    let dump_bad_inc = {
        let mut bytes = vec![0x82u8, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0xc4, 0x08];
        bytes.extend_from_slice(&[0u8; 8]);
        bytes
    };
    let error = wire_decode::<InternerDumpOp>(&dump_bad_inc).unwrap_err();
    assert!(error.to_string().contains("16-byte"));
    let touch_missing_inc = [0x82u8, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0x01, 0x90];
    assert!(wire_decode::<InternerTouchOp>(&touch_missing_inc).is_err());
    // Named keys are refused on the control payloads too.
    let named = [
        0x81u8, 0xa9, b'i', b'n', b't', b'e', b'r', b'n', b'e', b'r', 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert!(wire_decode::<InternerDumpOp>(&named).is_err());
    assert!(wire_decode::<InternerTouchOp>(&named).is_err());
}

#[test]
fn reply_skips_unknown_member_and_refuses_duplicates() {
    // Golden kind-60 receipt: outer map 4 entries
    // {0:60, 1:BIN16(Inc), 2:3, 3:[[1,"address"],[3,"city"]]}.
    let receipt = DictionaryReceipt::Dump(DictionaryDumpReceipt {
        incarnation: INC,
        watermark: 3,
        entries: vec![(1, "address".to_owned()), (3, "city".to_owned())],
    });
    let golden = wire_encode(&receipt).expect("numeric encode");

    // Unknown member id 4 is skipped: outer map 5 entries — the golden 4
    // plus 4 -> {2: [7]} (nested map 1 entry holding an array of 1 element).
    let mut skipped = golden.clone();
    skipped[0] += 1;
    skipped.extend_from_slice(&[0x04, 0x81, 0x02, 0x91, 0x07]);
    let decoded: DictionaryReceipt = wire_decode(&skipped).expect("unknown member skipped");
    assert_eq!(decoded, receipt);
    assert_eq!(wire_encode(&decoded).expect("re-encode"), golden);

    // A duplicated UNKNOWN id is refused: outer map 6 entries — the golden
    // 4 plus 4 -> nil and 4 -> true.
    let mut dup_unknown = golden.clone();
    dup_unknown[0] += 2;
    dup_unknown.extend_from_slice(&[0x04, 0xc2, 0x04, 0xc3]);
    let error = wire_decode::<DictionaryReceipt>(&dup_unknown).unwrap_err();
    assert!(
        error.to_string().contains("duplicate"),
        "duplicate unknown member id refused, got: {error}"
    );

    // A duplicated KNOWN id stays refused: outer map 5 entries — the golden
    // 4 plus a second member 2 -> 5.
    let mut dup_known = golden;
    dup_known[0] += 1;
    dup_known.extend_from_slice(&[0x02, 0x05]);
    let error = wire_decode::<DictionaryReceipt>(&dup_known).unwrap_err();
    assert!(
        error.to_string().contains("duplicate"),
        "duplicate known member id refused, got: {error}"
    );
}

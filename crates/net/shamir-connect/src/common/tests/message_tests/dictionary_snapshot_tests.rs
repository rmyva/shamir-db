//! `RepoDictionarySnapshot` numeric wire codec: round trips, exact bytes
//! and hostile/short/oversize payloads with member-id decode errors
//! (field-id-dictionary-delivery §1).

use crate::common::wire::{dictionary_caps, RepoDictionarySnapshot};
use rmp_serde::from_slice;

/// Opaque 16-byte dictionary incarnation token used across the tests.
const INC: [u8; 16] = [
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f,
];

fn snapshot(complete: bool) -> RepoDictionarySnapshot {
    RepoDictionarySnapshot {
        database: "db".to_owned(),
        repo: "main".to_owned(),
        incarnation: INC,
        watermark: 2,
        complete,
        entries: if complete {
            vec![(1, "address".to_owned()), (2, "city".to_owned())]
        } else {
            Vec::new()
        },
    }
}

#[test]
fn snapshot_round_trips_in_both_completeness_modes() {
    for complete in [true, false] {
        let value = snapshot(complete);
        let bytes = rmp_serde::to_vec(&value).expect("numeric encode");
        let decoded: RepoDictionarySnapshot = from_slice(&bytes).expect("numeric decode");
        assert_eq!(decoded, value);
    }
}

#[test]
fn complete_snapshot_pins_exact_wire_bytes() {
    let bytes = rmp_serde::to_vec(&snapshot(true)).expect("numeric encode");
    // {0:"db", 1:"main", 2:BIN16(Inc), 3:2, 4:true,
    //  5:[[1,"address"],[2,"city"]]}
    let mut expected = vec![
        0x86, 0x00, 0xa2, b'd', b'b', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0xc4, 0x10,
    ];
    expected.extend_from_slice(&INC);
    expected.extend_from_slice(&[
        0x03, 0x02, 0x04, 0xc3, 0x05, 0x92, 0x01, 0xa7, b'a', b'd', b'd', b'r', b'e', b's', b's',
        0x02, 0xa4, b'c', b'i', b't', b'y',
    ]);
    assert_eq!(bytes, expected, "exact complete-snapshot wire bytes");
}

#[test]
fn incomplete_snapshot_carries_no_entries() {
    let value = snapshot(false);
    let bytes = rmp_serde::to_vec(&value).expect("numeric encode");
    // member 5 is an empty array
    assert!(bytes.ends_with(&[0xc2, 0x05, 0x90]), "member 4:false, 5:[]");
    let decoded: RepoDictionarySnapshot = from_slice(&bytes).expect("numeric decode");
    assert!(!decoded.complete);
    assert!(decoded.entries.is_empty());
    assert_eq!(decoded.watermark, 2);
    assert_eq!(decoded.incarnation, INC);
}

#[test]
fn decode_refuses_hostile_members_with_member_errors() {
    // Entries present while complete=false.
    let incomplete_with_entries = {
        let mut bytes = rmp_serde::to_vec(&snapshot(false)).expect("encode");
        let last = bytes.len() - 1;
        assert_eq!(bytes[last], 0x90, "member 5 is an empty array");
        bytes[last] = 0x91; // one entry
        bytes.extend_from_slice(&[0x92, 0x01, 0xa1, b'x']);
        bytes
    };
    // Named member key.
    let named_key = [
        0x86u8, 0xa1, b'0', 0xa2, b'd', b'b', 0xa1, b'1', 0xa4, b'm', b'a', b'i', b'n', 0xa1, b'2',
        0xc4, 0x10, 0xa1, b'3', 0x00, 0xa1, b'4', 0xc2, 0xa1, b'5', 0x90,
    ];
    // Wrong incarnation width (BIN8).
    let short_inc = {
        let mut bytes = vec![
            0x86u8, 0x00, 0xa2, b'd', b'b', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0xc4, 0x08,
        ];
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&[0x03, 0x00, 0x04, 0xc3, 0x05, 0x90]);
        bytes
    };
    // Duplicate member 0.
    let duplicate_member = {
        let mut bytes = rmp_serde::to_vec(&snapshot(true)).expect("encode");
        bytes[0] = 0x87;
        bytes.extend_from_slice(&[0x00, 0xa2, b'd', b'b']);
        bytes
    };
    // Descending ids: rebuild the frame with [[2,"a"],[1,"b"]].
    let descending = {
        let mut bytes = vec![
            0x86u8, 0x00, 0xa2, b'd', b'b', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0xc4, 0x10,
        ];
        bytes.extend_from_slice(&INC);
        bytes.extend_from_slice(&[
            0x03, 0x00, 0x04, 0xc3, 0x05, 0x92, 0x92, 0x02, 0xa1, b'a', 0x92, 0x01, 0xa1, b'b',
        ]);
        bytes
    };
    for (label, bytes) in [
        ("entries while incomplete", incomplete_with_entries),
        ("named member key", named_key.to_vec()),
        ("short incarnation", short_inc),
        ("duplicate member", duplicate_member),
        ("descending ids", descending),
    ] {
        let error = from_slice::<RepoDictionarySnapshot>(&bytes).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("member"),
            "{label}: expected a member-id decode error, got: {message}"
        );
    }
}

#[test]
fn decode_refuses_missing_members_and_bad_entries() {
    let empty_map = [0x80u8];
    let zero_id = {
        let mut bytes = vec![
            0x86u8, 0x00, 0xa2, b'd', b'b', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0xc4, 0x10,
        ];
        bytes.extend_from_slice(&INC);
        bytes.extend_from_slice(&[0x03, 0x00, 0x04, 0xc3, 0x05, 0x91, 0x92, 0x00, 0xa1, b'x']);
        bytes
    };
    let duplicate_name = {
        let mut bytes = vec![
            0x86u8, 0x00, 0xa2, b'd', b'b', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0xc4, 0x10,
        ];
        bytes.extend_from_slice(&INC);
        bytes.extend_from_slice(&[
            0x03, 0x00, 0x04, 0xc3, 0x05, 0x92, 0x92, 0x01, 0xa1, b'x', 0x92, 0x02, 0xa1, b'x',
        ]);
        bytes
    };
    let empty_name = {
        let mut bytes = vec![
            0x86u8, 0x00, 0xa2, b'd', b'b', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0xc4, 0x10,
        ];
        bytes.extend_from_slice(&INC);
        bytes.extend_from_slice(&[0x03, 0x00, 0x04, 0xc3, 0x05, 0x91, 0x92, 0x01, 0xa0]);
        bytes
    };
    for (label, bytes) in [
        ("empty map", empty_map.to_vec()),
        ("zero id", zero_id),
        ("duplicate name", duplicate_name),
        ("empty name", empty_name),
    ] {
        assert!(
            from_slice::<RepoDictionarySnapshot>(&bytes).is_err(),
            "{label}: decode must be refused"
        );
    }
}

#[test]
fn encode_refuses_incomplete_snapshot_with_entries_and_cap_overflow() {
    let mut value = snapshot(false);
    value.entries = vec![(1, "x".to_owned())];
    assert!(rmp_serde::to_vec(&value).is_err());
    // The caps are pinned so a later widening is a deliberate act.
    assert_eq!(dictionary_caps::INC_BYTES, 16);
    assert_eq!(dictionary_caps::MAX_NAME_BYTES, 256);
    const { assert!(dictionary_caps::MAX_ENTRIES >= 1) };
}

#[test]
fn snapshot_serde_impls_reject_hostile_trailing_bytes_and_bare_scalars() {
    let complete = rmp_serde::to_vec(&snapshot(true)).expect("encode");
    let mut trailing = complete.clone();
    trailing.push(0xff);
    assert!(from_slice::<RepoDictionarySnapshot>(&trailing).is_err());
    let bare_scalar = [0xc0u8];
    assert!(from_slice::<RepoDictionarySnapshot>(&bare_scalar).is_err());
    let positional = [0x90u8];
    assert!(from_slice::<RepoDictionarySnapshot>(&positional).is_err());
}

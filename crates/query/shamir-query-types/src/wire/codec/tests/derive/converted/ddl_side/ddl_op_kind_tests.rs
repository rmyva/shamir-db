use crate::read::DdlOpKind;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DdlOpKindTwin {
    CreateHashIndex {
        index_name: String,
        table_name: String,
    },
    CreateUniqueHashIndex {
        index_name: String,
        table_name: String,
    },
    DropHashIndex {
        index_name: String,
    },
    DropUniqueHashIndex {
        index_name: String,
    },
    RenameHashIndex {
        old_name: String,
        new_name: String,
    },
    RenameUniqueHashIndex {
        old_name: String,
        new_name: String,
    },
    DropIndex2 {
        index_name: String,
    },
    DropSortedIndex {
        index_name: String,
    },
    RenameSortedIndex {
        old_name: String,
        new_name: String,
    },
    RenameIndex2 {
        old_name: String,
        new_name: String,
    },
    Other,
}

// Hand-derived maps: the outer map/id is 2 bytes; each payload map has its
// declaration-indexed field ids. Counts and both recounts are recorded per literal.
// 15 bytes; recount 1: 2 outer + 1 payload header + 4+8 fields; recount 2: 3+4+8=15.
const CREATE_HASH_INDEX: &[u8] = &[
    0x81, 0x00, 0x82, 0x00, 0xa2, 0x69, 0x78, 0x01, 0xa6, 0x6f, 0x72, 0x64, 0x65, 0x72, 0x73,
];
// 14 bytes; recount 1: 2 outer + 1 payload header + 4+7 fields; recount 2: 3+4+7=14.
const CREATE_UNIQUE_HASH_INDEX: &[u8] = &[
    0x81, 0x01, 0x82, 0x00, 0xa2, 0x75, 0x78, 0x01, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73,
];
// 7 bytes; recount 1: 2 outer + 1 payload header + 4 field; recount 2: 3+4=7.
const DROP_HASH_INDEX: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0xa2, 0x69, 0x78];
// 7 bytes; recount 1: 2 outer + 1 payload header + 4 field; recount 2: 3+4=7.
const DROP_UNIQUE_HASH_INDEX: &[u8] = &[0x81, 0x03, 0x81, 0x00, 0xa2, 0x75, 0x78];
// 19 bytes; recount 1: 2 outer + 1 payload header + 8+8 fields; recount 2: 3+8+8=19.
const RENAME_HASH_INDEX: &[u8] = &[
    0x81, 0x04, 0x82, 0x00, 0xa6, 0x6f, 0x6c, 0x64, 0x5f, 0x69, 0x78, 0x01, 0xa6, 0x6e, 0x65, 0x77,
    0x5f, 0x69, 0x78,
];
// 19 bytes; recount 1: 2 outer + 1 payload header + 8+8 fields; recount 2: 3+8+8=19.
const RENAME_UNIQUE_HASH_INDEX: &[u8] = &[
    0x81, 0x05, 0x82, 0x00, 0xa6, 0x6f, 0x6c, 0x64, 0x5f, 0x75, 0x78, 0x01, 0xa6, 0x6e, 0x65, 0x77,
    0x5f, 0x75, 0x78,
];
// 12 bytes; recount 1: 2 outer + 1 payload header + 9 field; recount 2: 3+9=12.
const DROP_INDEX2: &[u8] = &[
    0x81, 0x06, 0x81, 0x00, 0xa7, 0x66, 0x74, 0x73, 0x5f, 0x69, 0x64, 0x78,
];
// 15 bytes; recount 1: 2 outer + 1 payload header + 12 field; recount 2: 3+12=15.
const DROP_SORTED_INDEX: &[u8] = &[
    0x81, 0x07, 0x81, 0x00, 0xaa, 0x73, 0x6f, 0x72, 0x74, 0x65, 0x64, 0x5f, 0x69, 0x64, 0x78,
];
// 27 bytes; recount 1: 2 outer + 1 payload header + 12+12 fields; recount 2: 3+12+12=27.
const RENAME_SORTED_INDEX: &[u8] = &[
    0x81, 0x08, 0x82, 0x00, 0xaa, 0x6f, 0x6c, 0x64, 0x5f, 0x73, 0x6f, 0x72, 0x74, 0x65, 0x64, 0x01,
    0xaa, 0x6e, 0x65, 0x77, 0x5f, 0x73, 0x6f, 0x72, 0x74, 0x65, 0x64,
];
// 21 bytes; recount 1: 2 outer + 1 payload header + 9+9 fields; recount 2: 3+9+9=21.
const RENAME_INDEX2: &[u8] = &[
    0x81, 0x09, 0x82, 0x00, 0xa7, 0x6f, 0x6c, 0x64, 0x5f, 0x66, 0x74, 0x73, 0x01, 0xa7, 0x6e, 0x65,
    0x77, 0x5f, 0x66, 0x74, 0x73,
];

#[test]
fn ddl_op_kind_variants_have_exact_numeric_and_named_bytes() {
    let cases = [
        (
            DdlOpKind::CreateHashIndex {
                index_name: "ix".into(),
                table_name: "orders".into(),
            },
            DdlOpKindTwin::CreateHashIndex {
                index_name: "ix".into(),
                table_name: "orders".into(),
            },
            CREATE_HASH_INDEX,
        ),
        (
            DdlOpKind::CreateUniqueHashIndex {
                index_name: "ux".into(),
                table_name: "users".into(),
            },
            DdlOpKindTwin::CreateUniqueHashIndex {
                index_name: "ux".into(),
                table_name: "users".into(),
            },
            CREATE_UNIQUE_HASH_INDEX,
        ),
        (
            DdlOpKind::DropHashIndex {
                index_name: "ix".into(),
            },
            DdlOpKindTwin::DropHashIndex {
                index_name: "ix".into(),
            },
            DROP_HASH_INDEX,
        ),
        (
            DdlOpKind::DropUniqueHashIndex {
                index_name: "ux".into(),
            },
            DdlOpKindTwin::DropUniqueHashIndex {
                index_name: "ux".into(),
            },
            DROP_UNIQUE_HASH_INDEX,
        ),
        (
            DdlOpKind::RenameHashIndex {
                old_name: "old_ix".into(),
                new_name: "new_ix".into(),
            },
            DdlOpKindTwin::RenameHashIndex {
                old_name: "old_ix".into(),
                new_name: "new_ix".into(),
            },
            RENAME_HASH_INDEX,
        ),
        (
            DdlOpKind::RenameUniqueHashIndex {
                old_name: "old_ux".into(),
                new_name: "new_ux".into(),
            },
            DdlOpKindTwin::RenameUniqueHashIndex {
                old_name: "old_ux".into(),
                new_name: "new_ux".into(),
            },
            RENAME_UNIQUE_HASH_INDEX,
        ),
        (
            DdlOpKind::DropIndex2 {
                index_name: "fts_idx".into(),
            },
            DdlOpKindTwin::DropIndex2 {
                index_name: "fts_idx".into(),
            },
            DROP_INDEX2,
        ),
        (
            DdlOpKind::DropSortedIndex {
                index_name: "sorted_idx".into(),
            },
            DdlOpKindTwin::DropSortedIndex {
                index_name: "sorted_idx".into(),
            },
            DROP_SORTED_INDEX,
        ),
        (
            DdlOpKind::RenameSortedIndex {
                old_name: "old_sorted".into(),
                new_name: "new_sorted".into(),
            },
            DdlOpKindTwin::RenameSortedIndex {
                old_name: "old_sorted".into(),
                new_name: "new_sorted".into(),
            },
            RENAME_SORTED_INDEX,
        ),
        (
            DdlOpKind::RenameIndex2 {
                old_name: "old_fts".into(),
                new_name: "new_fts".into(),
            },
            DdlOpKindTwin::RenameIndex2 {
                old_name: "old_fts".into(),
                new_name: "new_fts".into(),
            },
            RENAME_INDEX2,
        ),
        (DdlOpKind::Other, DdlOpKindTwin::Other, &[0x0a][..]),
    ];

    assert_eq!(cases.len(), 11);
    // Generic local (non-wire-mode) named serialization of these plain
    // serde values is allowed and stays byte-equal to the plain twin; only
    // the numeric wire bytes and roundtrip are pinned on the numeric
    // contract.
    for (value, twin, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<DdlOpKind>(golden).unwrap(), value);
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<DdlOpKind>(&named).unwrap(), value);
    }
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<DdlOpKind>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn ddl_op_kind_rejects_frames_with_plain_serde_decode_classes() {
    assert_rejected(&[0x81, 0x0b, 0xc0], Expected::Decode);
    assert_rejected(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_rejected(&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier);
    assert_rejected(&[0x80], Expected::Decode);
    assert_rejected(&[0x00], Expected::Decode);
    assert_rejected(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::Decode);
    assert_rejected(&[0x81, 0x00, 0x81, 0x00, 0xc0], Expected::Decode);
    assert_rejected(
        &[0x81, 0x02, 0x81, 0x00, 0xa1, b'x', 0xff],
        Expected::Decode,
    );
}

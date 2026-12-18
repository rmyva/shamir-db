use crate::read::ReadQuery;
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};
use crate::TableRef;

const NAMED_STRING: &[u8] = &[0xa5, b'u', b's', b'e', b'r', b's'];
const NAMED_PAIR: &[u8] = &[
    0x92, 0xa3, b'h', b'o', b't', 0xa8, b's', b'e', b's', b's', b'i', b'o', b'n', b's',
];
const NAMED_MAP: &[u8] = &[
    0x82, 0xa4, b'r', b'e', b'p', b'o', 0xa3, b'h', b'o', b't', 0xa5, b't', b'a', b'b', b'l', b'e',
    0xa8, b's', b'e', b's', b's', b'i', b'o', b'n', b's',
];
const NUMERIC_MAIN: &[u8] = &[0xa5, b'u', b's', b'e', b'r', b's'];
const NUMERIC_OTHER: &[u8] = &[
    0x92, 0xa3, b'h', b'o', b't', 0xa8, b's', b'e', b's', b's', b'i', b'o', b'n', b's',
];
const READ_QUERY_NAMED: &[u8] = &[
    0x82, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e', b'l',
    b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p',
    b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2,
];

#[test]
fn table_ref_named_forms_remain_unchanged() {
    assert_eq!(
        rmp_serde::to_vec_named(&TableRef::new("users")).unwrap(),
        NAMED_STRING
    );
    assert_eq!(
        rmp_serde::to_vec_named(&TableRef::with_repo("hot", "sessions")).unwrap(),
        NAMED_PAIR
    );
    assert_eq!(
        rmp_serde::from_slice::<TableRef>(NAMED_STRING).unwrap(),
        TableRef::new("users")
    );
    assert_eq!(
        rmp_serde::from_slice::<TableRef>(NAMED_PAIR).unwrap(),
        TableRef::with_repo("hot", "sessions")
    );
    assert_eq!(
        rmp_serde::from_slice::<TableRef>(NAMED_MAP).unwrap(),
        TableRef::with_repo("hot", "sessions")
    );

    let default_repo_map = [
        0x81, 0xa5, b't', b'a', b'b', b'l', b'e', 0xa5, b'u', b's', b'e', b'r', b's',
    ];
    assert_eq!(
        rmp_serde::from_slice::<TableRef>(&default_repo_map).unwrap(),
        TableRef::new("users")
    );
    let duplicate_repo = [
        0x83, 0xa4, b'r', b'e', b'p', b'o', 0xa3, b'h', b'o', b't', 0xa4, b'r', b'e', b'p', b'o',
        0xa4, b'c', b'o', b'l', b'd', 0xa5, b't', b'a', b'b', b'l', b'e', 0xa8, b's', b'e', b's',
        b's', b'i', b'o', b'n', b's',
    ];
    assert!(rmp_serde::from_slice::<TableRef>(&duplicate_repo).is_err());
    let duplicate_table = [
        0x82, 0xa5, b't', b'a', b'b', b'l', b'e', 0xa5, b'u', b's', b'e', b'r', b's', 0xa5, b't',
        b'a', b'b', b'l', b'e', 0xa5, b'o', b't', b'h', b'e', b'r',
    ];
    assert!(rmp_serde::from_slice::<TableRef>(&duplicate_table).is_err());
    let unknown = [
        0x81, 0xa7, b'u', b'n', b'k', b'n', b'o', b'w', b'n', 0xa1, b'x',
    ];
    assert!(rmp_serde::from_slice::<TableRef>(&unknown).is_err());
    let missing_table = [0x81, 0xa4, b'r', b'e', b'p', b'o', 0xa3, b'h', b'o', b't'];
    assert!(rmp_serde::from_slice::<TableRef>(&missing_table).is_err());
}

#[test]
fn table_ref_wire_bytes_match_named_forms_and_round_trip() {
    let cases = [
        (TableRef::new("users"), NUMERIC_MAIN),
        (TableRef::with_repo("hot", "sessions"), NUMERIC_OTHER),
    ];
    for (value, expected) in cases {
        assert_eq!(wire_encode(&value).unwrap(), expected);
        assert_eq!(wire_decode::<TableRef>(expected).unwrap(), value);
        assert!(!is_wire_mode());
    }
}

#[test]
fn table_ref_wire_rejects_maps_and_every_non_string_non_pair_shape() {
    fn assert_invalid_shape(bytes: &[u8]) {
        assert!(matches!(
            wire_decode::<TableRef>(bytes),
            Err(StrictIdsError::InvalidShape)
        ));
        assert!(!is_wire_mode(), "wire mode must be restored after errors");
    }

    // The map form remains accepted only by the named decoder.
    assert_invalid_shape(NAMED_MAP);
    assert_invalid_shape(&[0xc0]); // nil
    assert_invalid_shape(&[0x01]); // integer
    assert_invalid_shape(&[0x81, 0xa1, b'x', 0xa1, b'y']); // string-key map
    assert_invalid_shape(&[0x93, 0xa1, b'a', 0xa1, b'b', 0xa1, b'c']); // three elements
    assert_invalid_shape(&[0x91, 0xa1, b'a']); // one element
    assert_invalid_shape(&[0x92, 0xa1, b'a', 0x01]); // non-string element
    assert_invalid_shape(&[0x92, 0xc0, 0xa1, b'b']); // nil element

    let trailing = [0xa5, b'u', b's', b'e', b'r', b's', 0xff];
    assert!(matches!(
        wire_decode::<TableRef>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after trailing bytes"
    );
}

#[test]
fn read_query_named_parent_bytes_are_refused() {
    let value = ReadQuery::new("users");
    assert!(rmp_serde::to_vec_named(&value).is_err());
    assert!(rmp_serde::from_slice::<ReadQuery>(READ_QUERY_NAMED).is_err());
}

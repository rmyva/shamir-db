use crate::ops::write::DVal;
use crate::read::{QueryRecord, QueryResult, ReadQuery, ScopeTable};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::{CursorId, DbRequest, DbResponse};

fn query() -> ReadQuery {
    ReadQuery::new("users")
}

fn page(records: Vec<QueryRecord>) -> QueryResult {
    QueryResult {
        records,
        ..QueryResult::default()
    }
}

/// The canonical §B.6 scope table: one `["main", Inc16 of 00..0f]` entry.
fn scope_table() -> Vec<ScopeTable> {
    vec![ScopeTable {
        repo: "main".into(),
        incarnation: (0..=15u8).collect(),
    }]
}

// Design §B target shape (v5, merged production grammar): indexed members 0
// query_version, 1 db, 2 query, 3 page_size, 4 scopes (member-4 one-target
// scopes table `[[repo, Inc16]]` = [ ["main", bin16 00..0f] ]), member count
// 0x85. Production `DbRequest::CreateCursor` carries the typed `scopes`
// field (mandatory at v5) and `CURRENT_QUERY_LANG_VERSION` is 5, so these
// are the exact production encoder bytes, asserted POSITIVELY below.
const CREATE_CURSOR_NUMERIC: &[u8] = &[
    0x81, 0x11, 0x85, 0x00, 0x05, 0x01, 0xa3, b'd', b'b', b'0', 0x02, 0x82, 0x00, 0xa5, b'u', b's',
    b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, 0x03, 0x32, //
    0x04, // §B member 4: scopes = [["main", bin16(00..0f)]]
    0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
    0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];
// LEGACY v4 probe (no member 4): the former production shape. `scopes` is
// MANDATORY at v5, so these bytes are now a typed refusal stimulus, never a
// positive oracle.
const CREATE_CURSOR_LEGACY_V4_NUMERIC: &[u8] = &[
    0x81, 0x11, 0x84, 0x00, 0x04, 0x01, 0xa3, b'd', b'b', b'0', 0x02, 0x82, 0x00, 0xa5, b'u', b's',
    b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, 0x03, 0x32,
];
const CREATE_CURSOR_NAMED: &[u8] = &[
    0x85, 0xa2, b'o', b'p', 0xad, b'c', b'r', b'e', b'a', b't', b'e', b'_', b'c', b'u', b'r', b's',
    b'o', b'r', 0xad, b'q', b'u', b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n',
    0x04, 0xa2, b'd', b'b', 0xa3, b'd', b'b', b'0', 0xa5, b'q', b'u', b'e', b'r', b'y', 0x82, 0xa4,
    b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e', b'l', b'e', b'c',
    b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p', b'e', 0xa3,
    b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2, 0xa9, b'p', b'a',
    b'g', b'e', b'_', b's', b'i', b'z', b'e', 0x32,
];

#[test]
fn create_cursor_root_has_exact_numeric_bytes_and_named_refusal() {
    let request = DbRequest::CreateCursor {
        query_version: crate::wire::db_message::CURRENT_QUERY_LANG_VERSION,
        db: "db0".into(),
        query: query(),
        page_size: 50,
        scopes: scope_table(),
    };
    // POSITIVE design/production oracle: the typed v5 value encodes EXACTLY
    // the §B member-4 scopes frame and decodes back to itself.
    assert_eq!(wire_encode(&request).unwrap(), CREATE_CURSOR_NUMERIC);
    assert!(matches!(
        wire_decode::<DbRequest>(CREATE_CURSOR_NUMERIC).unwrap(),
        DbRequest::CreateCursor { query_version: 5, db, query: decoded, page_size: 50, scopes }
            if db == "db0" && decoded == query() && scopes == scope_table()
    ));
    // Legacy v4 probe (no mandatory member 4) is refused by the v5 decoder.
    assert!(
        wire_decode::<DbRequest>(CREATE_CURSOR_LEGACY_V4_NUMERIC).is_err(),
        "scopes are mandatory at v5: the member-4-less legacy frame must be refused"
    );
    assert!(!crate::wire::codec::is_wire_mode());
    assert!(wire_decode::<DbRequest>(CREATE_CURSOR_NAMED).is_err());
}

#[test]
fn cursor_page_empty_and_populated_numeric_bytes_and_named_refusal() {
    let empty = DbResponse::CursorPage {
        cursor_id: CursorId(42),
        page: Box::new(page(vec![])),
        has_more: false,
    };
    const EMPTY_NUMERIC: &[u8] = &[
        0x81, 0x16, 0x83, 0x00, 0x2a, 0x01, 0x81, 0x01, 0x90, 0x02, 0xc2,
    ];
    const EMPTY_NAMED: &[u8] = &[
        0x84, 0xa4, b'k', b'i', b'n', b'd', 0xab, b'c', b'u', b'r', b's', b'o', b'r', b'_', b'p',
        b'a', b'g', b'e', 0xa9, b'c', b'u', b'r', b's', b'o', b'r', b'_', b'i', b'd', 0x2a, 0xa4,
        b'p', b'a', b'g', b'e', 0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x90, 0xa8,
        b'h', b'a', b's', b'_', b'm', b'o', b'r', b'e', 0xc2,
    ];
    assert_eq!(wire_encode(&empty).unwrap(), EMPTY_NUMERIC);
    assert!(
        matches!(wire_decode::<DbResponse>(EMPTY_NUMERIC).unwrap(), DbResponse::CursorPage { cursor_id: CursorId(42), page: decoded, has_more: false } if *decoded == page(vec![]))
    );
    assert!(wire_decode::<DbResponse>(EMPTY_NAMED).is_err());

    let populated = DbResponse::CursorPage {
        cursor_id: CursorId(42),
        page: Box::new(page(vec![QueryRecord::Result(DVal::Int(7), None)])),
        has_more: true,
    };
    const POPULATED_NUMERIC: &[u8] = &[
        0x81, 0x16, 0x83, 0x00, 0x2a, 0x01, 0x81, 0x01, 0x91, 0x81, 0x18, 0x81, 0x00, 0x07, 0x02,
        0xc3,
    ];
    const POPULATED_NAMED: &[u8] = &[
        0x84, 0xa4, b'k', b'i', b'n', b'd', 0xab, b'c', b'u', b'r', b's', b'o', b'r', b'_', b'p',
        b'a', b'g', b'e', 0xa9, b'c', b'u', b'r', b's', b'o', b'r', b'_', b'i', b'd', 0x2a, 0xa4,
        b'p', b'a', b'g', b'e', 0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x91, 0x07,
        0xa8, b'h', b'a', b's', b'_', b'm', b'o', b'r', b'e', 0xc3,
    ];
    assert_eq!(wire_encode(&populated).unwrap(), POPULATED_NUMERIC);
    assert!(
        matches!(wire_decode::<DbResponse>(POPULATED_NUMERIC).unwrap(), DbResponse::CursorPage { cursor_id: CursorId(42), page: decoded, has_more: true } if *decoded == page(vec![QueryRecord::Result(DVal::Int(7), None)]))
    );
    assert!(wire_decode::<DbResponse>(POPULATED_NAMED).is_err());
}

#[test]
fn cursor_roots_reject_unknown_tags_bad_payloads_and_extra_entries() {
    let unknown = [0x81, 0x63, 0xc0];
    let error = wire_decode::<DbRequest>(&unknown).unwrap_err();
    assert!(matches!(
        error,
        crate::wire::codec::StrictIdsError::InvalidIdentifier
    ));
    let error = wire_decode::<DbResponse>(&unknown).unwrap_err();
    assert!(matches!(
        error,
        crate::wire::codec::StrictIdsError::InvalidIdentifier
    ));
    let nil_payload = [0x81, 0x1b, 0xc0];
    let error = wire_decode::<DbResponse>(&nil_payload).unwrap_err();
    assert!(matches!(
        error,
        crate::wire::codec::StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(_))
    ));
    match error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message)) => assert_eq!(
            message,
            "invalid type: unit value, expected struct __WireCodecDbResponseRecordPayload"
        ),
        other => panic!("{other:?}"),
    }
    let mut extra_entry = vec![0x82, 0x11];
    extra_entry.extend_from_slice(&CREATE_CURSOR_NUMERIC[2..]);
    extra_entry.extend_from_slice(&[0x00, 0xc0]);
    let error = wire_decode::<DbRequest>(&extra_entry).unwrap_err();
    assert!(matches!(
        error,
        crate::wire::codec::StrictIdsError::MultipleEntries
    ));
}

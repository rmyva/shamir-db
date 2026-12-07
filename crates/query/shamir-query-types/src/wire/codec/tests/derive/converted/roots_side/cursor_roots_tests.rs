use crate::read::{QueryRecord, QueryResult, ReadQuery};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::{CursorId, DbRequest, DbResponse};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

// FG-5a root-envelope oracles (task #221 follow-up): the cursor roots
// `DbRequest::CreateCursor` (request) and `DbResponse::CursorPage` /
// `DbResponse::Record` (responses), on top of the QueryResult::empty page
// and the pinned smallest ReadQuery from
// read_side/filter/read_query_tests.rs.
//
// Root grammar (wire/db_message.rs): `DbRequest` (db_message.rs:63-65) and
// `DbResponse` (db_message.rs:424-426) are `WireCodec` +
// `serde(remote = "Self", tag = "op"/"kind", rename_all = "snake_case")` —
// DbRequest's tag is "op", DbResponse's tag is "kind" — numeric root =
// one-entry map `{id: payload}` (variant ids in declaration order:
// CreateCursor 17, CursorPage 22, Record 27), named root = internally
// tagged `{"op"/"kind":"<snake_case>", ..}` with declaration-order string
// fields.
//
// Decoder naming per golden: NUMERIC frames are decoded with the strict
// numeric root decoder `wire_decode::<DbRequest/DbResponse>`; NAMED frames
// are decoded with the named root decoder
// `rmp_serde::from_slice::<DbRequest/DbResponse>` (the execute_oracle_tests
// negative control shows the numeric bytes are refused by the named
// decoder and vice versa).

fn smallest_query() -> ReadQuery {
    ReadQuery::new("users")
}

fn empty_page() -> QueryResult {
    QueryResult::default()
}

// Numeric CreateCursor golden, shared by the positive encode/decode oracle
// and the two-entry-root MultipleEntries case (both bytes must agree on the
// payload so the member-count check is the only thing under test there).
const CREATE_CURSOR_NUMERIC: &[u8] = &[
    0x81, 0x11, 0x84, 0x00, 0x04, 0x01, 0xa3, b'd', b'b', b'0', 0x02, 0x82, 0x00, 0xa5, b'u', b's',
    b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, 0x03, 0x32,
];

#[test]
fn create_cursor_root_has_exact_numeric_and_named_bytes() {
    let req = DbRequest::CreateCursor {
        query_version: crate::wire::db_message::CURRENT_QUERY_LANG_VERSION,
        db: "db0".into(),
        query: smallest_query(),
        page_size: 50,
    };
    // NUMERIC, 28 bytes; recount: root map1 (1) + variant key 17 = 0x11 (1)
    // + payload map4 (1) + query_version pair (2) + db pair (1 + 4) +
    // query pair (1 + 15 smallest ReadQuery) + page_size pair (2) = 28.
    // Decoded with the NUMERIC root decoder wire_decode::<DbRequest>.
    assert_eq!(wire_encode(&req).unwrap(), CREATE_CURSOR_NUMERIC);
    // DbRequest does not implement PartialEq, so the decoded variant's
    // fields are compared individually (execute_oracle_tests pattern).
    assert!(matches!(
        &wire_decode::<DbRequest>(CREATE_CURSOR_NUMERIC).unwrap(),
        DbRequest::CreateCursor {
            query_version,
            db,
            query,
            page_size,
        } if *query_version == 4
            && db == "db0"
            && *query == smallest_query()
            && *page_size == 50
    ));
    // NAMED, 104 bytes; recount: map5 (1) + "op"/"create_cursor" (3 + 10)
    // + "query_version"/4 (14 + 1) + "db"/"db0" (3 + 4) + "query"/named
    // ReadQuery (6 + 47) + "page_size"/50 (10 + 1) = 104. Decoded with the
    // NAMED root decoder rmp_serde::from_slice::<DbRequest>.
    const CREATE_CURSOR_NAMED: &[u8] = &[
        0x85, 0xa2, b'o', b'p', 0xad, b'c', b'r', b'e', b'a', b't', b'e', b'_', b'c', b'u', b'r',
        b's', b'o', b'r', 0xad, b'q', b'u', b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i',
        b'o', b'n', 0x04, 0xa2, b'd', b'b', 0xa3, b'd', b'b', b'0', 0xa5, b'q', b'u', b'e', b'r',
        b'y', 0x82, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's',
        b'e', b'l', b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4,
        b't', b'y', b'p', b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n',
        b'c', b't', 0xc2, 0xa9, b'p', b'a', b'g', b'e', b'_', b's', b'i', b'z', b'e', 0x32,
    ];
    assert_eq!(rmp_serde::to_vec_named(&req).unwrap(), CREATE_CURSOR_NAMED);
    assert!(matches!(
        &rmp_serde::from_slice::<DbRequest>(CREATE_CURSOR_NAMED).unwrap(),
        DbRequest::CreateCursor {
            query_version,
            db,
            query,
            page_size,
        } if *query_version == 4
            && db == "db0"
            && *query == smallest_query()
            && *page_size == 50
    ));
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn cursor_page_root_has_exact_numeric_and_named_bytes() {
    let res = DbResponse::CursorPage {
        cursor_id: CursorId(42),
        page: empty_page(),
        has_more: false,
    };
    // NUMERIC, 11 bytes; recount: root map1 (1) + variant key 22 = 0x16 (1)
    // + payload map3 (1) + cursor_id pair (1 + 1 transparent u64) + page
    // pair (1 + 3 QueryResult::default = {1: []}) + has_more pair (2) = 11.
    // Decoded with the NUMERIC root decoder wire_decode::<DbResponse>.
    const CURSOR_PAGE_NUMERIC: &[u8] = &[
        0x81, 0x16, 0x83, 0x00, 0x2a, 0x01, 0x81, 0x01, 0x90, 0x02, 0xc2,
    ];
    assert_eq!(wire_encode(&res).unwrap(), CURSOR_PAGE_NUMERIC);
    assert!(matches!(
        &wire_decode::<DbResponse>(CURSOR_PAGE_NUMERIC).unwrap(),
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } if *cursor_id == CursorId(42) && *page == empty_page() && !*has_more
    ));
    // NAMED, 54 bytes; recount: map4 (1) + "kind" key a4+4 (5) +
    // "cursor_page" ab+11 (12) + "cursor_id"/42 (10 + 1) + "page"/
    // {"records":[]} (5 + 10) + "has_more"/false (9 + 1) = 54. DbResponse's
    // tag is "kind", NOT "op" (db_message.rs:425). Decoded with the NAMED
    // root decoder rmp_serde::from_slice::<DbResponse>.
    const CURSOR_PAGE_NAMED: &[u8] = &[
        0x84, 0xa4, b'k', b'i', b'n', b'd', 0xab, b'c', b'u', b'r', b's', b'o', b'r', b'_', b'p',
        b'a', b'g', b'e', 0xa9, b'c', b'u', b'r', b's', b'o', b'r', b'_', b'i', b'd', 0x2a, 0xa4,
        b'p', b'a', b'g', b'e', 0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x90, 0xa8,
        b'h', b'a', b's', b'_', b'm', b'o', b'r', b'e', 0xc2,
    ];
    assert_eq!(rmp_serde::to_vec_named(&res).unwrap(), CURSOR_PAGE_NAMED);
    assert!(matches!(
        &rmp_serde::from_slice::<DbResponse>(CURSOR_PAGE_NAMED).unwrap(),
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } if *cursor_id == CursorId(42) && *page == empty_page() && !*has_more
    ));
    assert!(matches!(
        &rmp_serde::from_slice::<DbResponse>(CURSOR_PAGE_NAMED).unwrap(),
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } if *cursor_id == CursorId(42) && *page == empty_page() && !*has_more
    ));
}

#[test]
fn record_root_has_exact_numeric_and_named_bytes() {
    let res = DbResponse::Record {
        record: QueryRecord::Direct(QueryValue::Int(7)),
    };
    // NUMERIC, 5 bytes; recount: root map1 (1) + variant key 27 = 0x1b (1)
    // + payload map1 (1) + record pair (1 + 1 passthrough Int) = 5.
    // Decoded with the NUMERIC root decoder wire_decode::<DbResponse>.
    const RECORD_NUMERIC: &[u8] = &[0x81, 0x1b, 0x81, 0x00, 0x07];
    assert_eq!(wire_encode(&res).unwrap(), RECORD_NUMERIC);
    let record = QueryRecord::Direct(QueryValue::Int(7));
    assert!(matches!(
        &wire_decode::<DbResponse>(RECORD_NUMERIC).unwrap(),
        DbResponse::Record { record: got } if *got == record
    ));
    // NAMED, 21 bytes; recount: map2 (1) + "kind" key a4+4 (5) +
    // "record"/"record" (7 + 7) + 0x07 (1) = 21. DbResponse's tag is
    // "kind", NOT "op" (db_message.rs:425). Decoded with the NAMED root
    // decoder rmp_serde::from_slice::<DbResponse>.
    const RECORD_NAMED: &[u8] = &[
        0x82, 0xa4, b'k', b'i', b'n', b'd', 0xa6, b'r', b'e', b'c', b'o', b'r', b'd', 0xa6, b'r',
        b'e', b'c', b'o', b'r', b'd', 0x07,
    ];
    assert_eq!(rmp_serde::to_vec_named(&res).unwrap(), RECORD_NAMED);
    let record = QueryRecord::Direct(QueryValue::Int(7));
    assert!(matches!(
        &rmp_serde::from_slice::<DbResponse>(RECORD_NAMED).unwrap(),
        DbResponse::Record { record: got } if *got == record
    ));
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn cursor_roots_reject_unknown_tag_and_wrong_member_count() {
    // Unknown root tag 99 (0x63) carrying a nil payload — refused by the
    // numeric root decoder for BOTH roots (same contract as
    // roots_side/typed_error_tests.rs, spelled out here for the cursor
    // dispatch specifically).
    {
        let bytes = &[0x81u8, 0x63, 0xc0][..];
        let error = wire_decode::<DbRequest>(bytes).expect_err("unknown DbRequest tag decoded");
        assert!(
            typed_error_contract::matches(&error, Expected::InvalidIdentifier),
            "{bytes:02x?}: {error:?}, expected InvalidIdentifier"
        );
        let error = wire_decode::<DbResponse>(bytes).expect_err("unknown DbResponse tag decoded");
        assert!(
            typed_error_contract::matches(&error, Expected::InvalidIdentifier),
            "{bytes:02x?}: {error:?}, expected InvalidIdentifier"
        );
    }
    // Nil root payload on a KNOWN tag is a separate case from MultipleEntries:
    // Record id 27 with a nil payload (`c0`) fails while decoding the entry's
    // value, so the external-enum decoder surfaces it as the payload
    // StrictIdsError::Decode wrapping an rmp_serde Syntax error, NOT
    // MultipleEntries. One-byte length recount: 3 bytes total — root map1
    // (0x81, 1) + variant key 27 = 0x1b (1) + nil payload (0xc0, 1).
    // Decoded with the NUMERIC root decoder wire_decode::<DbResponse>.
    let nil_payload = &[0x81u8, 0x1b, 0xc0][..];
    let error = wire_decode::<DbResponse>(nil_payload).expect_err("nil Record payload decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{nil_payload:02x?}: {error:?}, expected Decode"
    );
    match &error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message)) => {
            let exact =
                "invalid type: unit value, expected struct __WireCodecDbResponseRecordPayload";
            assert_eq!(
                message, exact,
                "{nil_payload:02x?}: {message:?} != {exact:?}"
            );
        }
        other => panic!(
            "{nil_payload:02x?}: {other:?}, expected Decode(rmp_serde::decode::Error::Syntax(_))"
        ),
    }
    // Wrong member count: a two-entry root map is refused with
    // MultipleEntries — exactly one root entry is allowed. The first entry
    // must itself decode cleanly (a supported variant id plus a valid
    // indexed-map struct payload): the external-enum decoder reads the
    // entry's value BEFORE checking for a second key, so an undecodable
    // payload (e.g. Record id 27 with a nil payload) surfaces as a payload
    // Decode error instead of MultipleEntries. CreateCursor (DbRequest id
    // 17) with the golden payload from
    // create_cursor_root_has_exact_numeric_and_named_bytes, followed by a
    // second `{0: nil}` entry, is the simplest clean first entry.
    let mut two_entries = vec![0x82u8, 0x11];
    two_entries.extend_from_slice(&CREATE_CURSOR_NUMERIC[2..]);
    two_entries.extend_from_slice(&[0x00, 0xc0]);
    let error = wire_decode::<DbRequest>(&two_entries).expect_err("two-entry root decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::MultipleEntries),
        "{two_entries:02x?}: {error:?}, expected MultipleEntries"
    );
}

#[test]
fn get_record_root_has_exact_numeric_and_named_bytes() {
    let req = DbRequest::GetRecord {
        db: "db0".into(),
        repo: "main".into(),
        table: "users".into(),
        key: RecordId([7u8; 16]),
    };
    // NUMERIC, 40 bytes; recount: root map1 (1) + variant key 22 = 0x16 (1)
    // + payload map4 (1) + db pair (1 + 4) + repo pair (1 + 5) + table pair
    // (1 + 6) + key pair (1 + 18) = 40. The `key` value is the
    // `record_id_wire` bin codec (db_message.rs:404-420, serde_bytes
    // ByteArray<16>): a 16-byte msgpack bin frame `c4 10` + 16 x 0x07.
    // Decoded with the NUMERIC root decoder wire_decode::<DbRequest>.
    const GET_RECORD_NUMERIC: &[u8] = &[
        0x81, 0x16, 0x84, 0x00, 0xa3, b'd', b'b', b'0', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02,
        0xa5, b'u', b's', b'e', b'r', b's', 0x03, 0xc4, 0x10, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07,
        0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07,
    ];
    assert_eq!(wire_encode(&req).unwrap(), GET_RECORD_NUMERIC);
    // DbRequest does not implement PartialEq, so the decoded variant's
    // fields are compared individually (create_cursor pattern above).
    assert!(matches!(
        &wire_decode::<DbRequest>(GET_RECORD_NUMERIC).unwrap(),
        DbRequest::GetRecord { db, repo, table, key }
            if db == "db0" && repo == "main" && table == "users" && *key == RecordId([7u8; 16])
    ));
    // NAMED, 66 bytes; recount: map5 (1) + "op"/"get_record" (3 + 11) = 14 +
    // "db"/"db0" (3 + 4) + "repo"/"main" (5 + 5) + "table"/"users" (6 + 6)
    // + "key"/bin frame (4 + 18) = 66. The key is the same 16-byte msgpack
    // bin frame (bin8 `c4 10`, not a string — the private `record_id_wire`
    // adapter is applied on BOTH paths). Decoded with the NAMED root
    // decoder rmp_serde::from_slice::<DbRequest>.
    const GET_RECORD_NAMED: &[u8] = &[
        0x85, 0xa2, b'o', b'p', 0xaa, b'g', b'e', b't', b'_', b'r', b'e', b'c', b'o', b'r', b'd',
        0xa2, b'd', b'b', 0xa3, b'd', b'b', b'0', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a',
        b'i', b'n', 0xa5, b't', b'a', b'b', b'l', b'e', 0xa5, b'u', b's', b'e', b'r', b's', 0xa3,
        b'k', b'e', b'y', 0xc4, 0x10, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07,
        0x07, 0x07, 0x07, 0x07, 0x07, 0x07,
    ];
    assert_eq!(rmp_serde::to_vec_named(&req).unwrap(), GET_RECORD_NAMED);
    assert!(matches!(
        &rmp_serde::from_slice::<DbRequest>(GET_RECORD_NAMED).unwrap(),
        DbRequest::GetRecord { db, repo, table, key }
            if db == "db0" && repo == "main" && table == "users" && *key == RecordId([7u8; 16])
    ));
    assert!(!crate::wire::codec::is_wire_mode());
}

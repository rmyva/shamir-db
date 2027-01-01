use std::rc::Rc;

use shamir_query_types::read::{FieldId, ScopeTable};
use shamir_query_types::wire::{CursorId, DbRequest, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::write::DVal;

use crate::cursor::{
    cancel_cursor, check_cursor_query, create_cursor, create_cursor_with_version, fetch_next,
    try_create_cursor,
};
use crate::dict::{DictError, FieldResolver};
use crate::query::{Query, QueryBuildError};

// ── dictionary scope ────────────────────────────────────────────────

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a) — no network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// Fresh query builder bound to the test dictionary scope (FK1: `.with_scope`
/// is the explicit lowering step).
fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

/// Mandatory §B.6 scope fence for cursor requests (v5: names exactly the
/// target repo, never the db).
fn scopes() -> Vec<ScopeTable> {
    vec![ScopeTable {
        repo: "main".to_owned(),
        incarnation: vec![0x01; 16],
    }]
}

#[test]
fn create_cursor_builds_expected_request() {
    let req = create_cursor("app", q("users").build().unwrap(), 50, "main", [0x01; 16]);
    match req {
        DbRequest::CreateCursor {
            query_version,
            db,
            query,
            page_size,
            scopes: ref got_scopes,
        } => {
            assert_eq!(query_version, CURRENT_QUERY_LANG_VERSION);
            assert_eq!(db, "app");
            assert_eq!(page_size, 50);
            assert_eq!(query.from, q("users").build().unwrap().from);
            assert_eq!(got_scopes, &scopes());
        }
        other => panic!("expected DbRequest::CreateCursor, got {other:?}"),
    }
}

#[test]
fn create_cursor_matches_hand_constructed_request() {
    let built = create_cursor("app", q("users").build().unwrap(), 50, "main", [0x01; 16]);
    let expected = DbRequest::CreateCursor {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_string(),
        query: q("users").build().unwrap(),
        page_size: 50,
        scopes: scopes(),
    };

    // FK1: FieldId travels only under the numeric wire codec.
    let built_bytes = shamir_query_types::wire::codec::wire_encode(&built).unwrap();
    let expected_bytes = shamir_query_types::wire::codec::wire_encode(&expected).unwrap();
    assert_eq!(built_bytes, expected_bytes);
    let decoded: DbRequest = shamir_query_types::wire::codec::wire_decode(&built_bytes).unwrap();
    let re_bytes = shamir_query_types::wire::codec::wire_encode(&decoded).unwrap();
    assert_eq!(re_bytes, built_bytes);
}

#[test]
fn create_cursor_with_version_pins_explicit_version() {
    let req = create_cursor_with_version(
        1,
        "app",
        q("users").build().unwrap(),
        10,
        "main",
        [0x01; 16],
    );
    match req {
        DbRequest::CreateCursor {
            query_version,
            scopes: ref got_scopes,
            ..
        } => {
            assert_eq!(query_version, 1);
            assert_eq!(got_scopes, &scopes());
        }
        other => panic!("expected DbRequest::CreateCursor, got {other:?}"),
    }
}

/// Red before (#2839): the page was sent, and the server dropped it.
#[test]
fn a_query_with_a_page_of_its_own_is_refused() {
    for query in [
        q("users").limit(10),
        q("users").offset(0),
        q("users").page(1, 10),
        q("users").after(vec![DVal::Int(1)], None),
    ] {
        let query = query.build().unwrap();
        assert_eq!(
            check_cursor_query(&query),
            Err(QueryBuildError::PageOnCursor)
        );
        let refused = try_create_cursor("app", query, 50, "main", [0x01; 16]);
        assert_eq!(refused.unwrap_err(), QueryBuildError::PageOnCursor);
    }
    let whole = q("users").build().unwrap();
    assert!(matches!(
        try_create_cursor("app", whole, 50, "main", [0x01; 16]),
        Ok(DbRequest::CreateCursor { page_size: 50, .. })
    ));
}

#[test]
fn fetch_next_builds_expected_request() {
    let req = fetch_next(CursorId(7), Some(25));
    match req {
        DbRequest::FetchNext {
            cursor_id,
            page_size,
        } => {
            assert_eq!(cursor_id, CursorId(7));
            assert_eq!(page_size, Some(25));
        }
        other => panic!("expected DbRequest::FetchNext, got {other:?}"),
    }
}

#[test]
fn fetch_next_accepts_bare_u64_via_into() {
    let req = fetch_next(7u64, Some(25));
    assert!(matches!(
        req,
        DbRequest::FetchNext { cursor_id, .. } if cursor_id == CursorId(7)
    ));
}

#[test]
fn fetch_next_none_omits_page_size_override() {
    // CR-B3 (#769): omitting page_size falls back to the cursor's stored
    // CreateCursor-time default server-side.
    let req = fetch_next(CursorId(7), None);
    match req {
        DbRequest::FetchNext {
            cursor_id,
            page_size,
        } => {
            assert_eq!(cursor_id, CursorId(7));
            assert_eq!(page_size, None);
        }
        other => panic!("expected DbRequest::FetchNext, got {other:?}"),
    }
}

#[test]
fn cancel_cursor_builds_expected_request() {
    let req = cancel_cursor(CursorId(9));
    match req {
        DbRequest::CancelCursor { cursor_id } => assert_eq!(cursor_id, CursorId(9)),
        other => panic!("expected DbRequest::CancelCursor, got {other:?}"),
    }
}

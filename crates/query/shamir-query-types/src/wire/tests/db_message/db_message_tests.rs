use shamir_types::mpack;

use crate::batch::{
    IsolationLevel, TransactionInfo, VisibilityPendingReason, VisibilityState, VisibilityWait,
};
use crate::read::{ReadQuery, ScopeTable};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::cursor_id::CursorId;
use crate::wire::db_message::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use crate::wire::preflight::decode_db_request;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// `(variant id, payload)` of a numeric `{id: payload}` enum frame.
fn numeric_variant<T: serde::Serialize>(value: &T) -> (u64, rmpv::Value) {
    let bytes = wire_encode(value).expect("numeric encode");
    let root = rmpv::decode::read_value(&mut &bytes[..]).expect("numeric MessagePack");
    let (id, payload) = root.as_map().expect("enum envelope")[0].clone();
    (id.as_u64().expect("variant id"), payload)
}

/// Member `id` of a numeric struct map.
fn member(payload: &rmpv::Value, id: u64) -> Option<&rmpv::Value> {
    payload
        .as_map()?
        .iter()
        .find_map(|(key, value)| (key.as_u64() == Some(id)).then_some(value))
}

fn number(payload: &rmpv::Value, id: u64) -> Option<u64> {
    member(payload, id).and_then(rmpv::Value::as_u64)
}

fn text(payload: &rmpv::Value, id: u64) -> Option<&str> {
    member(payload, id).and_then(rmpv::Value::as_str)
}

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
    wire_decode(&wire_encode(value).expect("numeric encode")).expect("numeric decode")
}

#[test]
fn error_response_wire_bytes_are_unchanged_when_fault_is_boxed() {
    let response = DbResponse::Error {
        fault: Box::new(crate::wire::WireFault::code(
            crate::wire::WireFaultCode::Internal,
        )),
    };
    assert_eq!(
        crate::wire::codec::wire_encode(&response).unwrap(),
        hex("810e81000a"), // flat WireFault {0: code 10}
    );
}

/// Historical numeric request frames for the permanently tombstoned token
/// ids 13-16: both the bare `[id]` unit form and the `{id: nil}` map form are
/// refused at DECODE with the typed `StrictIdsError::InvalidIdentifier`.
#[test]
fn historical_token_request_ids_are_decode_rejected() {
    for id in 13u8..=16 {
        let frames: [Vec<u8>; 2] = [vec![id], vec![0x81, id, 0xc0]];
        for bytes in &frames {
            assert!(
                matches!(
                    wire_decode::<DbRequest>(bytes),
                    Err(StrictIdsError::InvalidIdentifier)
                ),
                "historical request id {id} frame {bytes:02x?} must be an invalid identifier"
            );
        }
    }
}

/// The old full named `create_api_token` golden frame (88 a2 6f 70 b0 ...
/// with every member present and the optional members nil) and the minimal
/// `list_api_tokens` named map are refused by BOTH the retired named serde
/// surface and the numeric wire decoder.
#[test]
fn historical_named_token_requests_are_decode_rejected() {
    let create_api_token = vec![
        0x88, 0xa2, b'o', b'p', 0xb0, b'c', b'r', b'e', b'a', b't', b'e', b'_', b'a', b'p', b'i',
        b'_', b't', b'o', b'k', b'e', b'n', 0xa5, b'l', b'a', b'b', b'e', b'l', 0xa3, b'a', b'b',
        b'c', 0xa8, b't', b't', b'l', b'_', b's', b'e', b'c', b's', 0xc0, 0xa4, b'm', b'o', b'd',
        b'e', 0xc0, 0xa8, b'c', b'h', b'a', b'n', b'n', b'e', b'l', b's', 0xc0, 0xa9, b'd', b'a',
        b't', b'a', b'b', b'a', b's', b'e', b's', 0xc0, 0xa8, b'f', b'o', b'r', b'_', b'u', b's',
        b'e', b'r', 0xc0, 0xa4, b'h', b'm', b'a', b'c', 0xc0,
    ];
    let list_api_tokens = rmp_serde::to_vec_named(&mpack!({ "op": "list_api_tokens" })).unwrap();
    for bytes in [create_api_token, list_api_tokens] {
        assert!(
            rmp_serde::from_slice::<DbRequest>(&bytes).is_err(),
            "named decode must refuse the historical token request {bytes:02x?}"
        );
        assert!(
            wire_decode::<DbRequest>(&bytes).is_err(),
            "wire decode must refuse the historical token request {bytes:02x?}"
        );
    }
}

/// Historical numeric response frames for the permanently tombstoned token
/// ids 7-10: bare `[7]`-`[10]` and the payload maps `{7: ..}`, `{8: ..}` and
/// `{10: ..}` are refused at DECODE with the typed invalid-identifier error.
#[test]
fn historical_token_response_ids_are_decode_rejected() {
    let payload_map = |id: u8, payload: &[u8]| {
        let mut bytes = vec![0x81, id];
        bytes.extend_from_slice(payload);
        bytes
    };
    let frames = [
        vec![7u8],
        vec![8],
        vec![9],
        vec![10],
        payload_map(7, &rmp_serde::to_vec_named(&mpack!({ "id": "t" })).unwrap()),
        payload_map(
            8,
            &rmp_serde::to_vec_named(&mpack!({ "tokens": [] })).unwrap(),
        ),
        payload_map(10, &[0x81, 0x00, 0x03]), // {0: 3} = {count: 3}
    ];
    for bytes in &frames {
        assert!(
            matches!(
                wire_decode::<DbResponse>(bytes),
                Err(StrictIdsError::InvalidIdentifier)
            ),
            "historical response frame {bytes:02x?} must be an invalid identifier"
        );
    }
}

/// Historical named response fixtures: the unit `api_token_revoked` map and
/// the payload-bearing `api_tokens_listed` / `api_token_created` maps are
/// refused by BOTH the named serde surface and the numeric wire decoder.
#[test]
fn historical_named_token_responses_are_decode_rejected() {
    let fixtures = [
        mpack!({ "kind": "api_token_revoked" }),
        mpack!({ "kind": "api_tokens_listed", "tokens": [] }),
        mpack!({
            "kind": "api_token_created",
            "id": "AAAAAAAAAAAAAAAAAAAAAA",
            "token": "shk1.secret",
            "label": "automation",
            "owner": "svc-account",
            "mode": "read_only",
            "channels": "both",
            "databases": null,
            "created_at_ns": 1_i64,
            "expires_at_ns": 2_i64
        }),
    ];
    for fixture in fixtures {
        let bytes = rmp_serde::to_vec_named(&fixture).unwrap();
        assert!(
            rmp_serde::from_slice::<DbResponse>(&bytes).is_err(),
            "named decode must refuse the historical token response {bytes:02x?}"
        );
        assert!(
            wire_decode::<DbResponse>(&bytes).is_err(),
            "wire decode must refuse the historical token response {bytes:02x?}"
        );
    }
}

#[test]
fn current_query_lang_version_is_five() {
    // v5: request-side field-ID/scope grammar + flat typed error response.
    assert_eq!(CURRENT_QUERY_LANG_VERSION, 5);
}

#[test]
fn tx_begin_request_roundtrip_and_tag() {
    let req = DbRequest::TxBegin {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        repo: "main".into(),
        isolation: Some(IsolationLevel::Serializable),
    };
    let (id, payload) = numeric_variant(&req);
    assert_eq!(id, 4);
    assert_eq!(text(&payload, 2), Some("main"));

    let back = round_trip(&req);
    assert!(matches!(
        back,
        DbRequest::TxBegin { repo, isolation: Some(IsolationLevel::Serializable), .. }
            if repo == "main"
    ));
}

#[test]
fn tx_begin_isolation_optional_and_query_version_defaults() {
    // Minimal payload {4: {1: "app", 2: "main"}}: no isolation, no query_version.
    let bytes = hex(concat!("8104", "82", "01a3617070", "02a46d61696e"));
    let req: DbRequest = wire_decode(&bytes).expect("numeric decode");
    match req {
        DbRequest::TxBegin {
            query_version,
            isolation,
            ..
        } => {
            assert_eq!(query_version, 0, "absent query_version is legacy");
            assert!(isolation.is_none(), "absent isolation decodes to None");
        }
        _ => panic!("expected TxBegin"),
    }
}

#[test]
fn tx_execute_request_roundtrip() {
    // BatchRequest is numeric-only (manual numeric fields), so the round
    // trip uses the numeric wire.
    let req = DbRequest::TxExecute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        tx_handle: 42,
        batch: crate::batch::BatchRequest::default()
            .with_id(1)
            .with_name(None)
            .with_transactional(true)
            .with_isolation(None)
            .with_durability(None)
            .with_index_visibility(None)
            .with_visibility_wait(None)
            .with_queries(shamir_collections::new_map())
            .with_return_all(true)
            .with_return_only(None)
            .with_limits(Default::default())
            .with_interner_epochs(Default::default())
            .with_scopes(Vec::new()),
    };
    let bytes = wire_encode(&req).expect("numeric encode");
    let back: DbRequest = wire_decode(&bytes).expect("numeric decode");
    assert!(matches!(back, DbRequest::TxExecute { tx_handle: 42, .. }));
    assert!(matches!(
        back,
        DbRequest::TxExecute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            ..
        }
    ));
}

#[test]
fn tx_commit_and_rollback_request_tags() {
    let (id, commit) = numeric_variant(&DbRequest::TxCommit {
        query_version: CURRENT_QUERY_LANG_VERSION,
        visibility_wait: None,
        db: "app".into(),
        tx_handle: 7,
    });
    assert_eq!(id, 6);
    assert_eq!(number(&commit, 3), Some(7));

    let (id, rollback) = numeric_variant(&DbRequest::TxRollback {
        db: "app".into(),
        tx_handle: 7,
    });
    assert_eq!(id, 7);
    assert_eq!(number(&rollback, 1), Some(7));
}

#[test]
fn visibility_commit_override_roundtrip_and_legacy_version() {
    // Wire-format subject: old TxCommit never declared visibility support;
    // {6: {2: "app", 3: 7}}.
    let bytes = hex(concat!("8106", "82", "02a3617070", "0307"));
    let legacy: DbRequest = wire_decode(&bytes).expect("numeric decode");
    assert!(matches!(
        legacy,
        DbRequest::TxCommit {
            query_version: 0,
            visibility_wait: None,
            ..
        }
    ));
    for wait in [
        crate::batch::VisibilityWait::Strict,
        crate::batch::VisibilityWait::Bounded { timeout_ms: 0 },
    ] {
        let request = DbRequest::TxCommit {
            query_version: CURRENT_QUERY_LANG_VERSION,
            visibility_wait: Some(wait),
            db: "app".into(),
            tx_handle: 7,
        };
        let back = round_trip(&request);
        assert!(matches!(
            back,
            DbRequest::TxCommit {
                query_version: CURRENT_QUERY_LANG_VERSION,
                visibility_wait: Some(actual),
                tx_handle: 7,
                ..
            } if actual == wait
        ));
    }
}

#[test]
fn tx_opened_response_roundtrip_and_tag() {
    let resp = DbResponse::TxOpened {
        tx_handle: 99,
        snapshot_version: 1234,
        isolation: "snapshot".into(),
    };
    let (id, payload) = numeric_variant(&resp);
    assert_eq!(id, 15);
    assert_eq!(number(&payload, 0), Some(99));

    assert!(matches!(
        round_trip(&resp),
        DbResponse::TxOpened { snapshot_version, .. } if snapshot_version == 1234
    ));
}

#[test]
fn tx_committed_response_carries_transaction_info() {
    let info = TransactionInfo::committed(5, 100, 105, true);
    let resp = DbResponse::TxCommitted { transaction: info };
    let (id, payload) = numeric_variant(&resp);
    assert_eq!(id, 17);
    let tx = member(&payload, 0).expect("transaction member");
    assert_eq!(number(tx, 1), Some(0), "status Committed");

    assert!(matches!(
        round_trip(&resp),
        DbResponse::TxCommitted { transaction } if transaction.is_committed()
    ));
}

#[test]
fn tx_committed_with_error_response_roundtrip() {
    let info = TransactionInfo::committed_with_error(
        5,
        100,
        107,
        false,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::WalDurability),
    );
    let resp = DbResponse::TxCommitted {
        transaction: info.clone(),
    };
    // Numeric row-14 wire shape, hand-derived from
    // docs/dev-artifacts/design/field-id-wire.md §A rows 14-15:
    // root {17: {0: info}} (TxCommitted = reply variant 17), and the
    // indexed TransactionInfo members 0 tx_id, 1 status, 4 error
    // (WireFault {0: 14}), 5 snapshot_version, 6 commit_version,
    // 7 materialized, 8 visibility (Visible = unit 0); the skipped
    // Option members 2 reason / 3 abort_code are absent.
    let bytes = wire_encode(&resp).expect("numeric encode");
    assert_eq!(
        bytes,
        hex(concat!(
            "8111", "81", "00", "87", "0005", "0100", "04", "81000e", "0564", "066b", "07c2",
            "0800"
        )), // 8: visibility Visible
        "TxCommitted-with-error numeric frame must match the derived bytes",
    );
    let back: DbResponse = wire_decode(&bytes).expect("numeric decode");
    assert!(matches!(&back, DbResponse::TxCommitted { transaction } if transaction == &info));
    let tx = match back {
        DbResponse::TxCommitted { transaction } => transaction,
        _ => unreachable!(),
    };
    assert_eq!(tx.tx_id, 5);
    assert!(tx.error.is_some());
    assert!(tx.reason.is_none());
}

#[test]
fn tx_rolled_back_response_tag() {
    let (id, payload) = numeric_variant(&DbResponse::TxRolledBack { tx_handle: 3 });
    assert_eq!(id, 18);
    assert_eq!(number(&payload, 0), Some(3));
}

#[test]
fn create_scram_user_debug_redacts_password() {
    let req = DbRequest::CreateScramUser {
        name: "bob".into(),
        password: "hunter2".into(),
        roles: vec![],
        hmac: None,
    };
    let dbg = format!("{:?}", req);
    assert!(
        !dbg.contains("hunter2"),
        "Debug output must not leak the cleartext password: {dbg}"
    );
    assert!(
        dbg.contains("SecretString(***)"),
        "Debug output must show the redacted SecretString marker: {dbg}"
    );
}

#[test]
fn create_scram_user_wire_roundtrip_preserves_password_and_shape() {
    let req = DbRequest::CreateScramUser {
        name: "bob".into(),
        password: "hunter2".into(),
        roles: vec!["reader".to_string()],
        hmac: Some("deadbeef".to_string()),
    };

    // The wire shape is unchanged: `password` still serializes as a plain
    // string, not a wrapped object — `SecretString`'s Serialize impl is a
    // transparent pass-through.
    let (id, payload) = numeric_variant(&req);
    assert_eq!(id, 3);
    assert_eq!(
        text(&payload, 1),
        Some("hunter2"),
        "password must serialize as a plain string on the wire"
    );

    match round_trip(&req) {
        DbRequest::CreateScramUser {
            name,
            password,
            roles,
            hmac,
        } => {
            assert_eq!(name, "bob");
            assert_eq!(password.reveal(), "hunter2");
            assert_eq!(roles, vec!["reader".to_string()]);
            assert_eq!(hmac, Some("deadbeef".to_string()));
        }
        _ => panic!("expected CreateScramUser"),
    }
}

// ============================================================================
// FG-5a: cursor wire protocol round-trips
// ============================================================================

#[test]
fn create_cursor_request_roundtrip_and_tag() {
    let req = DbRequest::CreateCursor {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        query: ReadQuery::new("users"),
        page_size: 50,
        scopes: vec![ScopeTable {
            repo: "main".into(),
            incarnation: vec![0u8; 16],
        }],
    };
    // Numeric wire shape, hand-derived from
    // docs/dev-artifacts/design/field-id-wire.md §A: root {17: payload}
    // (CreateCursor = request variant 17), indexed members 0 query_version,
    // 1 db, 2 query, 3 page_size, 4 scopes (§14 fence: one [repo, bin16]
    // entry; mandatory and nonempty, since empty scopes are never emitted).
    // The ReadQuery::new("users") subframe is
    // the smallest numeric read frame: {0: "users", 1: {0: [All], 1: false}}
    // (the readquery-smallest shared-vector shape; Select refuses the named
    // form on the wire).
    let bytes = wire_encode(&req).expect("numeric encode");
    assert_eq!(
        bytes,
        hex(concat!(
            "8111",
            "85",
            "0005",
            "01a3617070",
            "02",
            "8200a5757365727301",
            "8200910001c2",
            "0332",
            "049192a46d61696ec410",
            "00000000000000000000000000000000"
        )), // 3: page_size 50; 4: scopes [["main", bin16(0..16)]]
        "CreateCursor numeric frame must match the derived bytes",
    );
    assert_eq!(bytes[1], 0x11, "create_cursor root tag must be 17");

    let back: DbRequest = wire_decode(&bytes).expect("numeric decode");
    match back {
        DbRequest::CreateCursor {
            db,
            page_size,
            query,
            ..
        } => {
            assert_eq!(db, "app");
            assert_eq!(page_size, 50);
            assert_eq!(query.from, ReadQuery::new("users").from);
        }
        _ => panic!("expected CreateCursor"),
    }
}

#[test]
fn create_cursor_query_version_defaults_when_absent() {
    // Numeric frame with member 0 (query_version) omitted: the decoder must
    // default it to 0 (legacy), never an implicit opt-in to the current
    // version (db_message.rs `default_query_version`).
    let bytes = hex(concat!(
        "8111",
        "84",
        "01a3617070",
        "02",
        "8200a5757365727301",
        "8200910001c2",
        "0332",
        "049192a46d61696ec410",
        "00000000000000000000000000000000"
    ));
    match wire_decode::<DbRequest>(&bytes).expect("numeric decode") {
        DbRequest::CreateCursor { query_version, .. } => {
            assert_eq!(query_version, 0, "absent query_version is legacy");
        }
        _ => panic!("expected CreateCursor"),
    }
}

#[test]
fn create_cursor_named_with_empty_scopes_is_refused_never_decoded() {
    // Named grammar is retired: a named `create_cursor` with an empty scope
    // table is refused by the shared numeric preflight entry point before any
    // typed decode — it is never decoded into a `DbRequest`.
    let v = mpack!({
        "op": "create_cursor",
        "db": "app",
        "query": { "from": "users" },
        "page_size": 20_i64,
        "scopes": []
    });
    let bytes = rmp_serde::to_vec_named(&v).unwrap();
    assert!(
        decode_db_request(&bytes).is_err(),
        "named cursor request with empty scopes must be refused, never decoded"
    );
}

#[test]
fn fetch_next_request_roundtrip_and_tag() {
    let req = DbRequest::FetchNext {
        cursor_id: CursorId(42),
        page_size: Some(10),
    };
    let (id, payload) = numeric_variant(&req);
    assert_eq!(id, 18);
    assert_eq!(number(&payload, 0), Some(42));
    assert_eq!(number(&payload, 1), Some(10));

    assert!(matches!(
        round_trip(&req),
        DbRequest::FetchNext { cursor_id, page_size }
            if cursor_id == CursorId(42) && page_size == Some(10)
    ));
}

#[test]
fn fetch_next_request_page_size_none_roundtrips() {
    // Some(n) case above covers explicit per-call backpressure; this covers
    // the CR-B3 fallback-to-CreateCursor-default case (#769) — `page_size:
    // None` on the Rust side round-trips through msgpack (encodes as `null`,
    // same as every other bare `Option<T>` field with no
    // `skip_serializing_if`, e.g. `TxBegin::isolation`) back to `None`.
    let req = DbRequest::FetchNext {
        cursor_id: CursorId(42),
        page_size: None,
    };
    let (id, payload) = numeric_variant(&req);
    assert_eq!(id, 18);
    assert_eq!(number(&payload, 0), Some(42));

    assert!(matches!(
        round_trip(&req),
        DbRequest::FetchNext { cursor_id, page_size }
            if cursor_id == CursorId(42) && page_size.is_none()
    ));
}

#[test]
fn fetch_next_request_page_size_omitted_on_wire_defaults_to_none() {
    // A minimal payload {18: {0: 42}} that never mentions `page_size` (e.g. an
    // older/minimal client) must decode to `None`, mirroring the
    // `#[serde(default)]` behavior `tx_begin_isolation_optional_and_query_version_defaults`
    // already exercises for `TxBegin::isolation`.
    let bytes = hex(concat!("8112", "81", "002a"));
    let back: DbRequest = wire_decode(&bytes).expect("numeric decode");
    assert!(matches!(
        back,
        DbRequest::FetchNext { cursor_id, page_size }
            if cursor_id == CursorId(42) && page_size.is_none()
    ));
}

#[test]
fn cancel_cursor_request_roundtrip_and_tag() {
    let req = DbRequest::CancelCursor {
        cursor_id: CursorId(7),
    };
    let (id, payload) = numeric_variant(&req);
    assert_eq!(id, 19);
    assert_eq!(number(&payload, 0), Some(7));

    assert!(matches!(
        round_trip(&req),
        DbRequest::CancelCursor { cursor_id } if cursor_id == CursorId(7)
    ));
}

#[test]
fn cursor_id_serializes_as_bare_integer_not_wrapped_object() {
    // `#[serde(transparent)]` — must round-trip as a plain integer on the
    // wire, not `{ "0": 42 }`.
    let bytes = wire_encode(&CursorId(42)).expect("numeric encode");
    assert_eq!(bytes, [0x2a]);
}

#[test]
fn cursor_page_response_roundtrip_and_tag() {
    let resp = DbResponse::CursorPage {
        cursor_id: CursorId(5),
        page: Box::new(crate::read::QueryResult::records_only(vec![])),
        has_more: true,
    };
    let (id, payload) = numeric_variant(&resp);
    assert_eq!(id, 22);
    assert_eq!(number(&payload, 0), Some(5));
    assert_eq!(
        member(&payload, 2).and_then(rmpv::Value::as_bool),
        Some(true)
    );

    assert!(matches!(
        round_trip(&resp),
        DbResponse::CursorPage { cursor_id, has_more, .. }
            if cursor_id == CursorId(5) && has_more
    ));
}

#[test]
fn cursor_closed_response_roundtrip_and_tag() {
    let resp = DbResponse::CursorClosed {
        cursor_id: CursorId(11),
    };
    let (id, payload) = numeric_variant(&resp);
    assert_eq!(id, 23);
    assert_eq!(number(&payload, 0), Some(11));

    assert!(matches!(
        round_trip(&resp),
        DbResponse::CursorClosed { cursor_id } if cursor_id == CursorId(11)
    ));
}

// Wire-format tests deliberately construct DTOs, rather than bypassing serde.
#[test]
fn visibility_request_response_roundtrip_and_tags() {
    // Numeric wire shapes, hand-derived from
    // docs/dev-artifacts/design/field-id-wire.md §A rows 4-15: the enum
    // payloads ride numeric variant ids (Strict = unit 0, Bounded = {1:{0:ms}};
    // Visible = unit 0, Pending = {1:{0:through,1:blocking,2:reason}});
    // the named forms are refused by the numeric decoder.
    for (wait, wait_hex) in [
        (VisibilityWait::Strict, "00".to_string()),
        (
            VisibilityWait::Bounded { timeout_ms: 0 },
            "8101810000".to_string(),
        ),
        (
            VisibilityWait::Bounded { timeout_ms: 30_000 },
            "81018100cd7530".to_string(),
        ),
    ] {
        let request = DbRequest::WaitForVisibility {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            repo: "main".into(),
            // The u64 extreme is covered by the direct codec below.
            version: i64::MAX as u64,
            visibility_wait: wait,
        };
        let bytes = wire_encode(&request).expect("numeric encode");
        assert_eq!(
            bytes,
            hex(&format!(
                "810185000501a361707002a46d61696e03cf7fffffffffffffff04{wait_hex}"
            )), // 4: visibility_wait
            "WaitForVisibility numeric frame must match the derived bytes",
        );
        assert!(matches!(
            wire_decode::<DbRequest>(&bytes).unwrap(),
            DbRequest::WaitForVisibility {
                version: 9_223_372_036_854_775_807,
                visibility_wait,
                query_version: CURRENT_QUERY_LANG_VERSION,
                ..
            } if visibility_wait == wait,
        ));
    }
    let extreme = DbRequest::WaitForVisibility {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        repo: "main".into(),
        version: u64::MAX,
        visibility_wait: VisibilityWait::Strict,
    };
    let bytes = wire_encode(&extreme).expect("numeric encode");
    assert_eq!(
        bytes,
        hex(concat!(
            "8101850005",
            "01a3617070",
            "02a46d61696e",
            "03cfffffffffffffffff",
            "0400"
        )),
        "u64::MAX version must stay an unsigned 64-bit marker",
    );
    assert!(matches!(
        wire_decode::<DbRequest>(&bytes).unwrap(),
        DbRequest::WaitForVisibility {
            version: u64::MAX,
            ..
        }
    ));
    for (visibility, vis_hex) in [
        (VisibilityState::Visible, "00".to_string()),
        (
            VisibilityState::Pending {
                visible_through: 40,
                blocking_version: 41,
                reason: VisibilityPendingReason::Timeout,
            },
            "810183002801290200".to_string(),
        ),
        (
            VisibilityState::Pending {
                visible_through: 40,
                blocking_version: 41,
                reason: VisibilityPendingReason::ReopenRequired,
            },
            "810183002801290201".to_string(),
        ),
    ] {
        let response = DbResponse::VisibilityObserved {
            version: 43,
            visibility,
        };
        let bytes = wire_encode(&response).expect("numeric encode");
        assert_eq!(
            bytes,
            hex(&format!("810182002b01{vis_hex}")), // 1: visibility
            "VisibilityObserved numeric frame must match the derived bytes",
        );
        assert!(matches!(
            wire_decode::<DbResponse>(&bytes).unwrap(),
            DbResponse::VisibilityObserved {
                version: 43,
                visibility: observed,
            } if observed == visibility,
        ));
    }
    let error = DbResponse::AsOfVisibilityTimeout {
        fault: Box::new(crate::wire::WireFault::code(
            crate::wire::WireFaultCode::Internal,
        )),
        requested: 43,
        visible_through: 40,
        blocking_version: 41,
    };
    let bytes = wire_encode(&error).expect("numeric encode");
    assert_eq!(
        bytes,
        hex(concat!(
            "8102", "84", "00", "81000a", "012b", "0228", "0329"
        )), // 3: blocking_version 41
        "AsOfVisibilityTimeout numeric frame must match the derived bytes",
    );
    assert!(matches!(
        wire_decode::<DbResponse>(&bytes).unwrap(),
        DbResponse::AsOfVisibilityTimeout {
            requested: 43,
            visible_through: 40,
            blocking_version: 41,
            ..
        },
    ));
}

// --- AUTH-KEY-IMPL lane 1 step 6: key-admin request/response round trips. ---

fn auth_key_view(revoked_at_ns: Option<u64>) -> crate::auth::auth_key::AuthKeyView {
    crate::auth::auth_key::AuthKeyView {
        kid: "k-1".into(),
        algorithm: crate::auth::auth_key::AuthKeyAlgorithm::Ed25519,
        public_key: vec![1, 2, 3],
        fingerprint: "fp".into(),
        label: "lab".into(),
        created_at_ns: 1000,
        revoked_at_ns,
        credential_version: 4,
    }
}

#[test]
fn auth_key_request_variants_numeric_roundtrip() {
    let cases: [(u8, DbRequest); 4] = [
        (
            28,
            DbRequest::ListAuthKeys {
                for_user: Some("alice".into()),
            },
        ),
        (
            29,
            DbRequest::BeginAuthKeyEnrollment {
                for_user: None,
                algorithm: crate::auth::auth_key::AuthKeyAlgorithm::Ed25519,
                public_key: vec![1, 2, 3],
                label: "lab".into(),
            },
        ),
        (
            30,
            DbRequest::AddAuthKey {
                for_user: Some("bob".into()),
                challenge_id: "ch-1".into(),
                public_key: vec![4, 5],
                signature: vec![6, 7, 8],
            },
        ),
        (
            31,
            DbRequest::RevokeAuthKey {
                for_user: None,
                kid: "k-1".into(),
            },
        ),
    ];
    for (id, request) in cases {
        let bytes = wire_encode(&request).expect("numeric encode");
        assert_eq!(&bytes[..2], &[0x81, id], "prefix for id {id}");
        let decoded = wire_decode::<DbRequest>(&bytes).expect("numeric decode");
        assert_eq!(format!("{decoded:?}"), format!("{request:?}"));
    }
}

#[test]
fn auth_key_response_variants_numeric_roundtrip() {
    let cases: [(u8, DbResponse); 4] = [
        (
            28,
            DbResponse::AuthKeysListed {
                keys: vec![auth_key_view(Some(9999)), auth_key_view(None)],
                user: Some("alice".into()),
            },
        ),
        (
            29,
            DbResponse::AuthKeyEnrollmentChallenge {
                challenge_id: "ch-1".into(),
                nonce: vec![7, 8, 9],
                expires_at_ns: 5000,
                user: Some("bob".into()),
            },
        ),
        (
            30,
            DbResponse::AuthKeyAdded {
                key: auth_key_view(None),
                user: Some("carol".into()),
            },
        ),
        (
            31,
            DbResponse::AuthKeyRevoked {
                kid: "k-1".into(),
                user: Some("dave".into()),
            },
        ),
    ];
    for (id, response) in cases {
        let bytes = wire_encode(&response).expect("numeric encode");
        assert_eq!(&bytes[..2], &[0x81, id], "prefix for id {id}");
        let decoded = wire_decode::<DbResponse>(&bytes).expect("numeric decode");
        assert_eq!(format!("{decoded:?}"), format!("{response:?}"));
    }
}

#[test]
fn response_user_uses_the_appended_numeric_field_id() {
    let cases = [
        (
            1,
            DbResponse::AuthKeysListed {
                keys: Vec::new(),
                user: Some("alice".into()),
            },
        ),
        (
            3,
            DbResponse::AuthKeyEnrollmentChallenge {
                challenge_id: "ch-1".into(),
                nonce: vec![1, 2, 3],
                expires_at_ns: 5,
                user: Some("alice".into()),
            },
        ),
        (
            1,
            DbResponse::AuthKeyAdded {
                key: auth_key_view(None),
                user: Some("alice".into()),
            },
        ),
        (
            1,
            DbResponse::AuthKeyRevoked {
                kid: "k-1".into(),
                user: Some("alice".into()),
            },
        ),
        (
            1,
            DbResponse::SessionsEnded(crate::wire::db_message::SessionsEnded {
                count: 1,
                user: Some("alice".into()),
            }),
        ),
    ];

    for (field_id, response) in cases {
        let bytes = wire_encode(&response).expect("numeric encode");
        let root = rmpv::decode::read_value(&mut &bytes[..]).expect("numeric MessagePack");
        let payload = root.as_map().expect("response enum map")[0].1.clone();
        let user = payload
            .as_map()
            .expect("response payload map")
            .iter()
            .find_map(|(key, value)| (key.as_u64() == Some(field_id)).then_some(value))
            .expect("appended user field");
        assert_eq!(user.as_str(), Some("alice"), "field id {field_id}");
        let decoded = wire_decode::<DbResponse>(&bytes).expect("numeric decode");
        assert_eq!(format!("{decoded:?}"), format!("{response:?}"));
    }
}

#[test]
fn auth_key_view_public_key_is_msgpack_bin_on_the_wire() {
    let bytes = wire_encode(&auth_key_view(None)).expect("numeric encode");
    assert!(
        bytes.windows(5).any(|w| w == [0xc4, 0x03, 1, 2, 3]),
        "public_key must be msgpack bin: {bytes:02x?}"
    );
}

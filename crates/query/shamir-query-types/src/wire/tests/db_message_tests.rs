use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::batch::{
    IsolationLevel, TransactionInfo, VisibilityPendingReason, VisibilityState, VisibilityWait,
};
use crate::read::{ReadQuery, ScopeTable};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::cursor_id::CursorId;
use crate::wire::db_message::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use crate::wire::preflight::decode_db_request;
use crate::wire::token_admin::{ApiTokenChannels, ApiTokenMode, ApiTokenView, CreatedApiToken};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

fn to_qv<T: serde::Serialize>(v: &T) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(v).unwrap();
    rmp_serde::from_slice(&bytes).unwrap()
}

fn from_qv<T: serde::de::DeserializeOwned>(qv: QueryValue) -> T {
    let bytes = rmp_serde::to_vec_named(&qv).unwrap();
    rmp_serde::from_slice(&bytes).unwrap()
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

#[test]
fn api_token_request_wire_roundtrips_and_missing_options_are_none() {
    let req = DbRequest::CreateApiToken {
        label: "automation".into(),
        ttl_secs: Some(3600),
        mode: Some(ApiTokenMode::ReadWrite),
        channels: Some(ApiTokenChannels::Rest),
        databases: Some(vec!["app".into()]),
        for_user: Some("svc-account".into()),
        hmac: Some("abcd".into()),
    };
    let bytes = rmp_serde::to_vec_named(&req).unwrap();
    let back: DbRequest = rmp_serde::from_slice(&bytes).unwrap();
    assert!(
        matches!(back, DbRequest::CreateApiToken { label, mode: Some(ApiTokenMode::ReadWrite), channels: Some(ApiTokenChannels::Rest), for_user: Some(for_user), .. } if label == "automation" && for_user == "svc-account")
    );
    let golden_req = DbRequest::CreateApiToken {
        label: "abc".into(),
        ttl_secs: None,
        mode: None,
        channels: None,
        databases: None,
        for_user: None,
        hmac: None,
    };
    let golden = vec![
        0x88, 0xa2, b'o', b'p', 0xb0, b'c', b'r', b'e', b'a', b't', b'e', b'_', b'a', b'p', b'i',
        b'_', b't', b'o', b'k', b'e', b'n', 0xa5, b'l', b'a', b'b', b'e', b'l', 0xa3, b'a', b'b',
        b'c', 0xa8, b't', b't', b'l', b'_', b's', b'e', b'c', b's', 0xc0, 0xa4, b'm', b'o', b'd',
        b'e', 0xc0, 0xa8, b'c', b'h', b'a', b'n', b'n', b'e', b'l', b's', 0xc0, 0xa9, b'd', b'a',
        b't', b'a', b'b', b'a', b's', b'e', b's', 0xc0, 0xa8, b'f', b'o', b'r', b'_', b'u', b's',
        b'e', b'r', 0xc0, 0xa4, b'h', b'm', b'a', b'c', 0xc0,
    ];
    assert_eq!(rmp_serde::to_vec_named(&golden_req).unwrap(), golden);
    let golden_decoded: DbRequest = rmp_serde::from_slice(&golden).unwrap();
    assert!(
        matches!(golden_decoded, DbRequest::CreateApiToken { label, ttl_secs: None, .. } if label == "abc")
    );
    let minimal =
        rmp_serde::to_vec_named(&shamir_types::mpack!({ "op": "list_api_tokens" })).unwrap();
    let decoded: DbRequest = rmp_serde::from_slice(&minimal).unwrap();
    assert!(matches!(
        decoded,
        DbRequest::ListApiTokens {
            for_user: None,
            hmac: None
        }
    ));
}

#[test]
fn api_token_response_secret_is_once_and_list_is_secret_free() {
    #[derive(serde::Serialize, serde::Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Legacy {
        ApiTokenCreated {
            id: String,
            token: crate::auth::SecretString,
            label: String,
            owner: String,
            mode: ApiTokenMode,
            channels: ApiTokenChannels,
            databases: Option<Vec<String>>,
            created_at_ns: u64,
            expires_at_ns: u64,
        },
    }
    let created = DbResponse::ApiTokenCreated(CreatedApiToken {
        id: "AAAAAAAAAAAAAAAAAAAAAA".into(),
        token: crate::auth::SecretString::from("shk1.secret".to_owned()),
        label: "automation".into(),
        owner: "svc-account".into(),
        mode: ApiTokenMode::ReadOnly,
        channels: ApiTokenChannels::Both,
        databases: Some(vec!["db".into()]),
        created_at_ns: 1,
        expires_at_ns: 2,
    });
    let bytes = rmp_serde::to_vec_named(&created).unwrap();
    assert_eq!(
        bytes
            .windows(b"shk1.secret".len())
            .filter(|part| *part == b"shk1.secret")
            .count(),
        1
    );
    assert!(!format!("{created:?}").contains("shk1.secret"));
    let legacy = Legacy::ApiTokenCreated {
        id: "AAAAAAAAAAAAAAAAAAAAAA".into(),
        token: crate::auth::SecretString::from("shk1.secret".to_owned()),
        label: "automation".into(),
        owner: "svc-account".into(),
        mode: ApiTokenMode::ReadOnly,
        channels: ApiTokenChannels::Both,
        databases: Some(vec!["db".into()]),
        created_at_ns: 1,
        expires_at_ns: 2,
    };
    let legacy_bytes = rmp_serde::to_vec_named(&legacy).unwrap();
    assert_eq!(bytes, legacy_bytes);
    let decoded: DbResponse = rmp_serde::from_slice(&legacy_bytes).unwrap();
    let DbResponse::ApiTokenCreated(decoded) = decoded else {
        panic!("created response roundtrip")
    };
    assert_eq!(decoded.id, "AAAAAAAAAAAAAAAAAAAAAA");
    assert_eq!(decoded.token.reveal(), "shk1.secret");
    assert_eq!(decoded.label, "automation");
    assert_eq!(decoded.owner, "svc-account");
    assert_eq!(decoded.mode, ApiTokenMode::ReadOnly);
    assert_eq!(decoded.channels, ApiTokenChannels::Both);
    assert_eq!(decoded.databases, Some(vec!["db".into()]));
    assert_eq!(decoded.created_at_ns, 1);
    assert_eq!(decoded.expires_at_ns, 2);
    let row = ApiTokenView {
        id: "AAAAAAAAAAAAAAAAAAAAAA".into(),
        label: "automation".into(),
        owner: "svc-account".into(),
        mode: ApiTokenMode::ReadOnly,
        channels: ApiTokenChannels::Both,
        databases: None,
        created_at_ns: 1,
        expires_at_ns: 2,
        revoked_at_ns: None,
    };
    let listed = DbResponse::ApiTokensListed { tokens: vec![row] };
    let bytes = rmp_serde::to_vec_named(&listed).unwrap();
    assert!(!bytes.windows(6).any(|part| part == b"secret"));
    assert!(!bytes.windows(3).any(|part| part == b"mac"));
    assert!(!bytes.windows(4).any(|part| part == b"hash"));
    let decoded: DbResponse = rmp_serde::from_slice(&bytes).unwrap();
    assert!(matches!(decoded, DbResponse::ApiTokensListed { tokens } if tokens.len() == 1));
}
#[test]
fn api_token_admin_wire_requests_and_responses_roundtrip() {
    let requests = [
        DbRequest::ListApiTokens {
            for_user: Some("svc".into()),
            hmac: None,
        },
        DbRequest::RevokeApiToken {
            id: "AAAAAAAAAAAAAAAAAAAAAA".into(),
            hmac: None,
        },
        DbRequest::RevokeUserTokens {
            user: Some("svc".into()),
            hmac: None,
        },
    ];
    for request in requests {
        let bytes = rmp_serde::to_vec_named(&request).unwrap();
        let decoded: DbRequest = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(rmp_serde::to_vec_named(&decoded).unwrap(), bytes);
    }
    let omitted: DbRequest = rmp_serde::from_slice(
        &rmp_serde::to_vec_named(&mpack!({"op":"create_api_token", "label":"x"})).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        omitted,
        DbRequest::CreateApiToken {
            ttl_secs: None,
            mode: None,
            channels: None,
            databases: None,
            for_user: None,
            ..
        }
    ));
    for invalid in [
        mpack!({"op":"create_api_token", "label":"x", "mode":"invalid"}),
        mpack!({"op":"create_api_token", "label":"x", "channels":"invalid"}),
    ] {
        let bytes = rmp_serde::to_vec_named(&invalid).unwrap();
        assert!(rmp_serde::from_slice::<DbRequest>(&bytes).is_err());
    }
    let responses = [
        DbResponse::ApiTokenCreated(CreatedApiToken {
            id: "AAAAAAAAAAAAAAAAAAAAAA".into(),
            token: crate::auth::SecretString::from("secret".to_owned()),
            label: "x".into(),
            owner: "u".into(),
            mode: ApiTokenMode::ReadOnly,
            channels: ApiTokenChannels::Both,
            databases: None,
            created_at_ns: 1,
            expires_at_ns: 2,
        }),
        DbResponse::ApiTokensListed {
            tokens: vec![ApiTokenView {
                id: "AAAAAAAAAAAAAAAAAAAAAA".into(),
                label: "x".into(),
                owner: "u".into(),
                mode: ApiTokenMode::ReadOnly,
                channels: ApiTokenChannels::Both,
                databases: None,
                created_at_ns: 1,
                expires_at_ns: 2,
                revoked_at_ns: None,
            }],
        },
        DbResponse::ApiTokenRevoked,
        DbResponse::ApiUserTokensRevoked { count: 1 },
    ];
    for response in responses {
        let bytes = rmp_serde::to_vec_named(&response).unwrap();
        let decoded: DbResponse = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(rmp_serde::to_vec_named(&decoded).unwrap(), bytes);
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
    let v = to_qv(&req);
    assert_eq!(v.get("op").and_then(QueryValue::as_str), Some("tx_begin"));
    assert_eq!(v.get("repo").and_then(QueryValue::as_str), Some("main"));
    assert_eq!(
        v.get("isolation").and_then(QueryValue::as_str),
        Some("serializable")
    );

    let back: DbRequest = from_qv(v);
    assert!(matches!(back, DbRequest::TxBegin { repo, .. } if repo == "main"));
}

#[test]
fn tx_begin_isolation_optional_and_query_version_defaults() {
    // Minimal payload — no isolation, no query_version (older/min client).
    let v = mpack!({
        "op": "tx_begin",
        "db": "app",
        "repo": "main"
    });
    let req: DbRequest = from_qv(v);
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
    // Numeric wire only: the named BatchRequest DTO is refused on decode.
    let req = DbRequest::TxExecute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        tx_handle: 42,
        batch: crate::batch::BatchRequest {
            id: 1,
            name: None,
            transactional: true,
            isolation: None,
            durability: None,
            index_visibility: None,
            visibility_wait: None,
            queries: shamir_collections::new_map(),
            return_all: true,
            return_only: None,
            limits: Default::default(),
            interner_epochs: Default::default(),
            scopes: Vec::new(),
        },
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
    let commit = to_qv(&DbRequest::TxCommit {
        query_version: CURRENT_QUERY_LANG_VERSION,
        visibility_wait: None,
        db: "app".into(),
        tx_handle: 7,
    });
    assert_eq!(
        commit.get("op").and_then(QueryValue::as_str),
        Some("tx_commit")
    );
    assert_eq!(
        commit.get("tx_handle").and_then(QueryValue::as_i64),
        Some(7)
    );

    let rollback = to_qv(&DbRequest::TxRollback {
        db: "app".into(),
        tx_handle: 7,
    });
    assert_eq!(
        rollback.get("op").and_then(QueryValue::as_str),
        Some("tx_rollback")
    );
    assert_eq!(
        rollback.get("tx_handle").and_then(QueryValue::as_i64),
        Some(7)
    );
}

#[test]
fn visibility_commit_override_roundtrip_and_legacy_version() {
    // Wire-format subject: old TxCommit never declared visibility support.
    let legacy: DbRequest = from_qv(mpack!({
        "op": "tx_commit",
        "db": "app",
        "tx_handle": 7_i64
    }));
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
        let back: DbRequest = from_qv(to_qv(&request));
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
    let v = to_qv(&resp);
    assert_eq!(
        v.get("kind").and_then(QueryValue::as_str),
        Some("tx_opened")
    );
    assert_eq!(v.get("tx_handle").and_then(QueryValue::as_i64), Some(99));

    let back: DbResponse = from_qv(v);
    assert!(matches!(
        back,
        DbResponse::TxOpened { snapshot_version, .. } if snapshot_version == 1234
    ));
}

#[test]
fn tx_committed_response_carries_transaction_info() {
    let info = TransactionInfo::committed(5, 100, 105, true);
    let resp = DbResponse::TxCommitted { transaction: info };
    let v = to_qv(&resp);
    assert_eq!(
        v.get("kind").and_then(QueryValue::as_str),
        Some("tx_committed")
    );
    let tx = v.get("transaction").expect("transaction key");
    assert_eq!(tx.get("status").and_then(QueryValue::as_i64), Some(0));

    let back: DbResponse = from_qv(v);
    assert!(matches!(
        back,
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
    let v = to_qv(&DbResponse::TxRolledBack { tx_handle: 3 });
    assert_eq!(
        v.get("kind").and_then(QueryValue::as_str),
        Some("tx_rolled_back")
    );
    assert_eq!(v.get("tx_handle").and_then(QueryValue::as_i64), Some(3));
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
    let v = to_qv(&req);
    assert_eq!(
        v.get("password").and_then(QueryValue::as_str),
        Some("hunter2"),
        "password must serialize as a plain string on the wire"
    );

    let bytes = rmp_serde::to_vec_named(&req).unwrap();
    let back: DbRequest = rmp_serde::from_slice(&bytes).unwrap();
    match back {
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
    let v = to_qv(&req);
    assert_eq!(v.get("op").and_then(QueryValue::as_str), Some("fetch_next"));
    assert_eq!(v.get("cursor_id").and_then(QueryValue::as_i64), Some(42));
    assert_eq!(v.get("page_size").and_then(QueryValue::as_i64), Some(10));

    let back: DbRequest = from_qv(v);
    assert!(matches!(
        back,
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
    let v = to_qv(&req);
    assert_eq!(v.get("op").and_then(QueryValue::as_str), Some("fetch_next"));
    assert_eq!(v.get("cursor_id").and_then(QueryValue::as_i64), Some(42));

    let back: DbRequest = from_qv(v);
    assert!(matches!(
        back,
        DbRequest::FetchNext { cursor_id, page_size }
            if cursor_id == CursorId(42) && page_size.is_none()
    ));
}

#[test]
fn fetch_next_request_page_size_omitted_on_wire_defaults_to_none() {
    // A minimal wire payload that never mentions `page_size` at all (e.g. an
    // older/minimal client) must decode to `None`, mirroring the
    // `#[serde(default)]` behavior `tx_begin_isolation_optional_and_query_version_defaults`
    // already exercises for `TxBegin::isolation`.
    let v = mpack!({
        "op": "fetch_next",
        "cursor_id": 42,
    });
    let back: DbRequest = from_qv(v);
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
    let v = to_qv(&req);
    assert_eq!(
        v.get("op").and_then(QueryValue::as_str),
        Some("cancel_cursor")
    );
    assert_eq!(v.get("cursor_id").and_then(QueryValue::as_i64), Some(7));

    let back: DbRequest = from_qv(v);
    assert!(matches!(
        back,
        DbRequest::CancelCursor { cursor_id } if cursor_id == CursorId(7)
    ));
}

#[test]
fn cursor_id_serializes_as_bare_integer_not_wrapped_object() {
    // `#[serde(transparent)]` — must round-trip as a plain integer on the
    // wire, not `{ "0": 42 }`.
    let v = to_qv(&CursorId(42));
    assert_eq!(v.as_i64(), Some(42));
}

#[test]
fn cursor_page_response_roundtrip_and_tag() {
    let resp = DbResponse::CursorPage {
        cursor_id: CursorId(5),
        page: Box::new(crate::read::QueryResult::records_only(vec![])),
        has_more: true,
    };
    let v = to_qv(&resp);
    assert_eq!(
        v.get("kind").and_then(QueryValue::as_str),
        Some("cursor_page")
    );
    assert_eq!(v.get("cursor_id").and_then(QueryValue::as_i64), Some(5));
    assert_eq!(v.get("has_more").and_then(QueryValue::as_bool), Some(true));

    let back: DbResponse = from_qv(v);
    assert!(matches!(
        back,
        DbResponse::CursorPage { cursor_id, has_more, .. }
            if cursor_id == CursorId(5) && has_more
    ));
}

#[test]
fn cursor_closed_response_roundtrip_and_tag() {
    let resp = DbResponse::CursorClosed {
        cursor_id: CursorId(11),
    };
    let v = to_qv(&resp);
    assert_eq!(
        v.get("kind").and_then(QueryValue::as_str),
        Some("cursor_closed")
    );
    assert_eq!(v.get("cursor_id").and_then(QueryValue::as_i64), Some(11));

    let back: DbResponse = from_qv(v);
    assert!(matches!(
        back,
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
